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

/// `UserInfo.FLAG_MANAGED_PROFILE`, in the hexadecimal flags `pm list users` prints.
const MANAGED: u32 = 0x20;

/// The users `pm list users` prints, such as `UserInfo{10:phonedriver-b:1010} running`.
fn users(listing: &str) -> Vec<Profile> {
    listing
        .lines()
        .filter_map(|l| {
            let inside = l.trim().strip_prefix("UserInfo{")?.rsplit_once('}')?.0;
            let (id, rest) = inside.split_once(':')?;
            let (name, flags) = rest.rsplit_once(':')?;
            Some(Profile {
                user: id.parse().ok()?,
                name: name.to_string(),
                managed: u32::from_str_radix(flags, 16).ok()? & MANAGED != 0,
            })
        })
        .collect()
}

async fn listed<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
) -> Result<Vec<Profile>> {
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

fn why_not(said: &str) -> &str {
    let line = first_line(said);
    line.split_once("Exception: ").map_or(line, |(_, why)| why)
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
    Ok(listed(run).await?.into_iter().find(|p| p.name == wanted))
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
    let had = of_lane(run, lane).await?;
    let on_the_device = installed(run, 0).await?;
    if let Some(missing) = apps.iter().find(|a| !on_the_device.contains(&a.0)) {
        return Err(refused(format!(
            "{} is not installed on this device, so no profile was made: install it first",
            missing.0
        )));
    }
    if let Some(profile) = had {
        install(run, profile.user, apps).await?;
        return Ok((profile, false));
    }
    let profile = create(run, serial, wanted).await?;
    if let Err(e) = start(run, profile.user, apps).await {
        return Err(match remove(run, profile.user).await {
            Ok(()) => e,
            Err(left) => refused(format!(
                "{e}; and Android user {}, made for it, is still on the device ({left}): `phonedriver profile rm --device {serial}+{lane}` tries again",
                profile.user
            )),
        });
    }
    Ok((profile, true))
}

/// A device holds one clone profile and one work profile (decision D623). The work profile is tried only when the
/// clone is refused and phonedriver already has a profile here, which is asked after the refusal because two lanes
/// can ask at once.
async fn create<F: Fn(String) -> R, R: Future<Output = Result<String>>>(
    run: &F,
    serial: &str,
    wanted: String,
) -> Result<Profile> {
    let ask = |kind: &str| run(format!("pm create-user --profileOf 0 {kind} {wanted}"));
    let made = |said: &str| {
        said.lines()
            .find_map(|l| l.trim().strip_prefix("Success: created user id "))
            .and_then(|n| n.trim().parse::<u32>().ok())
    };
    let said = ask("--user-type android.os.usertype.profile.CLONE").await?;
    if let Some(user) = made(&said) {
        return Ok(Profile {
            user,
            name: wanted,
            managed: false,
        });
    }
    if listed(run)
        .await?
        .iter()
        .all(|p| !p.name.starts_with(PREFIX))
    {
        return Err(refused(format!(
            "Android would not make a clone profile: {}. A device holds one; one made by something else stays that thing's to remove",
            why_not(&said)
        )));
    }
    let said = ask("--managed").await?;
    if let Some(user) = made(&said) {
        return Ok(Profile {
            user,
            name: wanted,
            managed: true,
        });
    }
    let held: Vec<(String, u32)> = listed(run)
        .await?
        .into_iter()
        .filter_map(|p| Some((p.name.strip_prefix(PREFIX)?.to_string(), p.user)))
        .collect();
    let lanes: Vec<String> = held
        .iter()
        .map(|(lane, user)| format!("lane {lane}'s (Android user {user})"))
        .collect();
    let removals: Vec<String> = held
        .iter()
        .map(|(lane, _)| format!("`phonedriver profile rm --device {serial}+{lane}`"))
        .collect();
    Err(refused(format!(
        "Android would not make another profile: {}. A device holds one clone and one work profile, and phonedriver's here: {}. {} removes one",
        why_not(&said),
        lanes.join(" and "),
        removals.join(" or ")
    )))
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
    while listed(run).await?.iter().any(|p| p.user == user) {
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
        users: Mutex<Vec<(u32, String, &'static str)>>,
        ran: Mutex<Vec<String>>,
        install_fails: bool,
        clone_refused: bool,
        /// Another lane's profile that appears while this one's clone is being refused.
        raced: bool,
        stays: bool,
    }

    impl Phone {
        fn new() -> Phone {
            Phone {
                most: 4,
                users: Mutex::new(vec![(0, "Owner".into(), "c13")]),
                ran: Mutex::new(Vec::new()),
                install_fails: false,
                clone_refused: false,
                raced: false,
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
                    for (id, name, flags) in users.iter() {
                        out.push_str(&format!("\tUserInfo{{{id}:{name}:{flags}}} running\n"));
                    }
                    out
                }
                ["pm", "list", "packages", "--user", _] => {
                    format!("package:{APP}\npackage:android\n")
                }
                ["pm", "create-user", .., name] => {
                    let flags = if words.contains(&"--managed") {
                        "1030"
                    } else {
                        "1010"
                    };
                    if self.raced && flags == "1010" && users.len() == 1 {
                        users.push((10, "phonedriver-a".into(), "1010"));
                    }
                    let refused = (self.clone_refused && flags == "1010")
                        || users.iter().any(|(_, _, f)| *f == flags);
                    if refused {
                        "Error: android.os.ServiceSpecificException: Cannot add more users of type android.os.usertype.profile.MANAGED. Maximum number of that type already exists. (code 6)\n"
                            .into()
                    } else {
                        let id = users.iter().map(|(id, ..)| *id).max().unwrap_or(0).max(9) + 1;
                        users.push((id, name.to_string(), flags));
                        format!("Success: created user id {id}\n")
                    }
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
                        users.retain(|(id, ..)| id.to_string() != *user);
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

    fn said_why_without_the_exception(e: &str) {
        assert!(
            e.contains(": Cannot add more users of type")
                && e.contains("(code 6)")
                && !e.contains("Exception")
                && !e.contains("Error:"),
            "{e}"
        );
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
                name: "phonedriver-b".into(),
                managed: false,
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
    async fn a_second_lane_is_given_a_work_profile_and_a_third_is_refused() {
        let phone = Phone::new();
        let run = |c| phone.run(c);
        let (first, _) = give(&run, "emulator-5554", "b", &apps()).await.unwrap();
        assert!(!first.managed);
        let (second, made) = give(&run, "emulator-5554", "c", &apps()).await.unwrap();
        assert!(made);
        assert_eq!(
            second,
            Profile {
                user: 11,
                name: "phonedriver-c".into(),
                managed: true,
            }
        );
        assert_eq!(
            phone.ran("pm create-user --profileOf 0 --managed phonedriver-c"),
            1
        );
        assert_eq!(
            phone.ran("pm install-existing --user 11 com.example.chat"),
            1
        );
        assert_eq!(of_lane(&run, "c").await.unwrap(), Some(second));
        assert_eq!(of_lane(&run, "b").await.unwrap(), Some(first));

        let e = give(&run, "emulator-5554", "d", &apps())
            .await
            .unwrap_err()
            .to_string();
        said_why_without_the_exception(&e);
        assert!(
            e.contains("phonedriver profile rm --device emulator-5554+b")
                && e.contains("phonedriver profile rm --device emulator-5554+c"),
            "{e}"
        );
        assert_eq!(phone.users.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_lane_that_loses_the_race_for_the_clone_gets_the_work_profile() {
        let phone = Phone {
            raced: true,
            ..Phone::new()
        };
        let (profile, made) = give(&|c| phone.run(c), "emulator-5554", "b", &apps())
            .await
            .unwrap();
        assert!(made && profile.managed, "{profile:?}");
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
        said_why_without_the_exception(&e);
        assert_eq!(phone.ran("pm create-user"), 1);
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
            .push((10, "phonedriver-b".into(), "1010"));
        let e = remove(&|c| phone.run(c), 10).await.unwrap_err().to_string();
        assert!(e.contains("still lists user 10"), "{e}");
        remove(&|c| phone.run(c), 0).await.unwrap_err();
    }
}
