//! The Android user profile of a lane: a clone of the main user named `phonedriver-<lane>` (decision D615). The name
//! is what marks it as phonedriver's, so a daemon that did not make it still knows to remove it.

use std::future::Future;
use std::time::Duration;

use phonedriver_core::device::{AppId, Profile};
use phonedriver_core::error::Error;

type Result<T> = std::result::Result<T, Error>;

const PREFIX: &str = "phonedriver-";
const GONE_LIMIT: Duration = Duration::from_secs(30);
const GONE_STEP: Duration = Duration::from_millis(250);

pub(crate) fn name(lane: &str) -> String {
    format!("{PREFIX}{lane}")
}

/// The users `pm list users` prints, such as `UserInfo{10:phonedriver-b:1000} running`: each id and name.
fn users(listing: &str) -> Vec<(u32, String)> {
    listing
        .lines()
        .filter_map(|l| {
            let inside = l.trim().strip_prefix("UserInfo{")?.rsplit_once('}')?.0;
            let (id, rest) = inside.split_once(':')?;
            Some((id.parse().ok()?, rest.rsplit_once(':')?.0.to_string()))
        })
        .collect()
}

async fn listed<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
) -> Result<Vec<(u32, String)>> {
    let said = run("pm list users".into()).await?;
    let found = users(&said);
    if found.is_empty() {
        return Err(unexpected("pm list users", &said));
    }
    Ok(found)
}

fn unexpected(command: &str, said: &str) -> Error {
    Error::Transport {
        detail: format!("`{command}` said: {}", first_line(said)),
    }
}

fn first_line(said: &str) -> &str {
    said.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("nothing")
}

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

async fn installed<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
    user: u32,
) -> Result<Vec<String>> {
    let command = format!("pm list packages --user {user}");
    let said = run(command.clone()).await?;
    let packages: Vec<String> = said
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(str::to_string)
        .collect();
    if packages.is_empty() {
        return Err(unexpected(&command, &said));
    }
    Ok(packages)
}

/// The profile `lane` has on the device, if phonedriver made one for it.
pub(crate) async fn of_lane<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
    lane: &str,
) -> Result<Option<Profile>> {
    let wanted = name(lane);
    Ok(listed(run)
        .await?
        .into_iter()
        .find(|(_, n)| *n == wanted)
        .map(|(user, name)| Profile { user, name }))
}

/// Gives `lane` its profile with `apps` in it, making it when there is none: `true` then. `serial` is for the
/// command a refusal names. A profile made here and left without its apps is removed again.
pub(crate) async fn give<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
    serial: &str,
    lane: &str,
    apps: &[AppId],
) -> Result<(Profile, bool)> {
    let command = "pm get-max-users";
    let said = run(command.into()).await?;
    let most: u32 = said
        .trim()
        .rsplit_once(':')
        .and_then(|(_, n)| n.trim().parse().ok())
        .ok_or_else(|| unexpected(command, &said))?;
    if most <= 1 {
        return Err(refused(format!(
            "this device allows one Android user only (`pm get-max-users` says {most}), so it cannot hold a profile and nothing was changed: use an emulator, or a second device"
        )));
    }
    let wanted = name(lane);
    let all = listed(run).await?;
    let had = all.iter().find(|(_, n)| *n == wanted).cloned();
    if had.is_none()
        && let Some((user, other)) = all.iter().find(|(_, n)| n.starts_with(PREFIX))
    {
        let other = other.strip_prefix(PREFIX).unwrap_or(other);
        return Err(refused(format!(
            "this device already has the profile of lane {other} (Android user {user}), and Android allows one clone profile a device: `phonedriver profile rm --device {serial}+{other}` removes it"
        )));
    }
    let on_the_device = installed(run, 0).await?;
    if let Some(missing) = apps.iter().find(|a| !on_the_device.contains(&a.0)) {
        return Err(refused(format!(
            "{} is not installed on this device, so no profile was made: install it first",
            missing.0
        )));
    }
    if let Some((user, name)) = had {
        let profile = Profile { user, name };
        install(run, profile.user, apps).await?;
        return Ok((profile, false));
    }
    let command = format!(
        "pm create-user --profileOf 0 --user-type android.os.usertype.profile.CLONE {wanted}"
    );
    let said = run(command).await?;
    let Some(user) = said
        .lines()
        .find_map(|l| l.trim().strip_prefix("Success: created user id "))
        .and_then(|n| n.trim().parse().ok())
    else {
        return Err(refused(format!(
            "Android would not make a clone profile: {}. A device holds one; one made by something else stays that thing's to remove",
            first_line(&said)
        )));
    };
    let profile = Profile { user, name: wanted };
    if let Err(e) = start(run, user, apps).await {
        return Err(match remove(run, user).await {
            Ok(()) => e,
            Err(left) => refused(format!(
                "{e}; and Android user {user}, made for it, is still on the device ({left}): `phonedriver profile rm --device {serial}+{lane}` tries again"
            )),
        });
    }
    Ok((profile, true))
}

async fn start<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
    user: u32,
    apps: &[AppId],
) -> Result<()> {
    let command = format!("am start-user -w {user}");
    let said = run(command.clone()).await?;
    if !said.contains("Success: user started") {
        return Err(unexpected(&command, &said));
    }
    // Seen in the probe (docs/spikes/multi-profile.md): typing on two hidden displays right after a user was made
    // blocked InputManagerService for 64 s and the system server restarted. The new user's broadcasts are the work
    // it was doing.
    run("am wait-for-broadcast-idle".into()).await?;
    install(run, user, apps).await
}

async fn install<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
    user: u32,
    apps: &[AppId],
) -> Result<()> {
    for app in apps {
        let command = format!("pm install-existing --user {user} {}", app.0);
        let said = run(command.clone()).await?;
        if !said.contains("installed for user") {
            return Err(unexpected(&command, &said));
        }
    }
    Ok(())
}

/// Removes `user` and everything in it, and returns once the device lists it no more.
pub(crate) async fn remove<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
    user: u32,
) -> Result<()> {
    if user == 0 {
        return Err(refused("user 0 is the device's own".into()));
    }
    let command = format!("pm remove-user {user}");
    let said = run(command.clone()).await?;
    if !said.contains("Success") {
        return Err(unexpected(&command, &said));
    }
    let began = tokio::time::Instant::now();
    while listed(run).await?.iter().any(|(id, _)| *id == user) {
        if began.elapsed() > GONE_LIMIT {
            return Err(Error::Transport {
                detail: format!(
                    "`{command}` said success, and `pm list users` still lists user {user} after {} s",
                    GONE_LIMIT.as_secs()
                ),
            });
        }
        tokio::time::sleep(GONE_STEP).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const APP: &str = "com.example.chat";

    /// A device that answers as the API 37 emulator did in the probe.
    struct Phone {
        most: u32,
        users: Mutex<Vec<(u32, String)>>,
        ran: Mutex<Vec<String>>,
        install_fails: bool,
        clone_refused: bool,
        stays: bool,
    }

    impl Phone {
        fn new() -> Phone {
            Phone {
                most: 4,
                users: Mutex::new(vec![(0, "Owner".into())]),
                ran: Mutex::new(Vec::new()),
                install_fails: false,
                clone_refused: false,
                stays: false,
            }
        }

        fn run(&self, command: String) -> std::future::Ready<Result<String>> {
            self.ran.lock().unwrap().push(command.clone());
            let words: Vec<&str> = command.split(' ').collect();
            let mut users = self.users.lock().unwrap();
            std::future::ready(Ok(match words.as_slice() {
                ["pm", "get-max-users"] => format!("Maximum supported users: {}\n", self.most),
                ["pm", "list", "users"] => {
                    let mut out = "Users:\n".to_string();
                    for (id, name) in users.iter() {
                        out.push_str(&format!("\tUserInfo{{{id}:{name}:1000}} running\n"));
                    }
                    out
                }
                ["pm", "list", "packages", "--user", _] => format!("package:{APP}\npackage:android\n"),
                ["pm", "create-user", .., name] if !self.clone_refused => {
                    users.push((10, name.to_string()));
                    "Success: created user id 10\n".into()
                }
                ["pm", "create-user", ..] => {
                    "Error: android.os.ServiceSpecificException: Cannot add more profiles (code 6)\n"
                        .into()
                }
                ["am", "start-user", "-w", _] => "Success: user started\n".into(),
                ["am", "wait-for-broadcast-idle"] => "All broadcast queues are idle!\n".into(),
                ["pm", "install-existing", ..] if self.install_fails => {
                    "Failure [INSTALL_FAILED]\n".into()
                }
                ["pm", "install-existing", "--user", user, app] => {
                    format!("Package {app} installed for user: {user}\n")
                }
                ["pm", "remove-user", user] => {
                    if !self.stays {
                        users.retain(|(id, _)| id.to_string() != *user);
                    }
                    "Success: removed user\n".into()
                }
                other => panic!("unexpected command {other:?}"),
            }))
        }

        fn ran(&self, start: &str) -> usize {
            self.ran
                .lock()
                .unwrap()
                .iter()
                .filter(|c| c.starts_with(start))
                .count()
        }
    }

    fn apps() -> Vec<AppId> {
        vec![AppId(APP.into())]
    }

    #[tokio::test]
    async fn a_lane_is_given_a_clone_profile_with_its_apps_and_keeps_it() {
        let phone = Phone::new();
        let run = |c| phone.run(c);
        let (profile, made) = give(&run, "emulator-5554", "b", &apps()).await.unwrap();
        assert!(made);
        assert_eq!(
            profile,
            Profile {
                user: 10,
                name: "phonedriver-b".into()
            }
        );
        assert_eq!(
            phone.ran("pm create-user --profileOf 0 --user-type android.os.usertype.profile.CLONE phonedriver-b"),
            1
        );
        assert_eq!(
            phone.ran("pm install-existing --user 10 com.example.chat"),
            1
        );
        assert_eq!(of_lane(&run, "b").await.unwrap(), Some(profile.clone()));
        assert_eq!(of_lane(&run, "a").await.unwrap(), None);

        let (again, made) = give(&run, "emulator-5554", "b", &apps()).await.unwrap();
        assert!(!made);
        assert_eq!(again, profile);
        assert_eq!(phone.ran("pm create-user"), 1);

        remove(&run, 10).await.unwrap();
        assert_eq!(of_lane(&run, "b").await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_device_of_one_user_is_refused_with_that_reason_and_left_alone() {
        let phone = Phone {
            most: 1,
            ..Phone::new()
        };
        let e = give(&|c| phone.run(c), "R000TEST", "b", &apps())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("one Android user only"), "{e}");
        assert_eq!(phone.ran("pm create-user"), 0);
    }

    #[tokio::test]
    async fn a_second_lanes_profile_is_refused_with_the_command_that_removes_the_first() {
        let phone = Phone::new();
        phone
            .users
            .lock()
            .unwrap()
            .push((11, "phonedriver-c".into()));
        let e = give(&|c| phone.run(c), "emulator-5554", "b", &apps())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("phonedriver profile rm --device emulator-5554+c"),
            "{e}"
        );
        assert_eq!(phone.ran("pm create-user"), 0);
    }

    #[tokio::test]
    async fn an_app_the_device_lacks_is_refused_before_a_profile_is_made() {
        let phone = Phone::new();
        let e = give(
            &|c| phone.run(c),
            "emulator-5554",
            "b",
            &[AppId("com.absent".into())],
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("com.absent is not installed"), "{e}");
        assert_eq!(phone.ran("pm create-user"), 0);
    }

    #[tokio::test]
    async fn a_clone_android_will_not_make_is_refused_in_its_words() {
        let phone = Phone {
            clone_refused: true,
            ..Phone::new()
        };
        let e = give(&|c| phone.run(c), "emulator-5554", "b", &apps())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("code 6"), "{e}");
    }

    #[tokio::test]
    async fn a_profile_that_cannot_take_its_apps_is_removed_again() {
        let phone = Phone {
            install_fails: true,
            ..Phone::new()
        };
        give(&|c| phone.run(c), "emulator-5554", "b", &apps())
            .await
            .unwrap_err();
        assert_eq!(phone.ran("pm remove-user 10"), 1);
        assert_eq!(phone.users.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_user_the_device_keeps_listing_is_not_called_removed() {
        let phone = Phone {
            stays: true,
            ..Phone::new()
        };
        phone
            .users
            .lock()
            .unwrap()
            .push((10, "phonedriver-b".into()));
        let e = remove(&|c| phone.run(c), 10).await.unwrap_err().to_string();
        assert!(e.contains("still lists user 10"), "{e}");
        remove(&|c| phone.run(c), 0).await.unwrap_err();
    }
}
