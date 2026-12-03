/// The Pixel launcher's search bar opens the Google app in a task of its own (seen on an API 37 emulator).
const LAUNCHER_SEARCH: (&str, &str) = (
    "com.google.android.apps.nexuslauncher",
    "com.google.android.googlequicksearchbox",
);

/// Whether keys meant for `meant` may go to `moved` after all: the two have activities in one task (a screen of
/// another package inside the app, as Settings' search is), or `moved` is the app the home screen's search bar opens.
/// `activities` is `dumpsys activity activities` (decision D924).
pub(crate) fn same_app(activities: &str, meant: &str, moved: &str) -> bool {
    if (meant, moved) == LAUNCHER_SEARCH {
        return true;
    }
    let in_tasks = |package: &str| -> Vec<&str> {
        activities
            .lines()
            .filter_map(|line| {
                let record = line.trim_start().strip_prefix("* Hist ")?;
                let mut words = record.split_once("ActivityRecord{")?.1.split_whitespace();
                let component = words.find(|w| w.contains('/'))?;
                // MagicOS closes the record after the component and writes the task id among the words that follow.
                let task = words.map(|w| w.trim_end_matches('}')).find(|w| {
                    w.strip_prefix('t')
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                })?;
                (component.split('/').next() == Some(package)).then_some(task)
            })
            .collect()
    };
    let theirs = in_tasks(moved);
    in_tasks(meant).iter().any(|task| theirs.contains(task))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTIVITIES: &str = "    topResumedActivity=ActivityRecord{72715644 u0 com.google.android.googlequicksearchbox/.InternalGoogleAppActivityEntrypoint t1572}
    * Hist  #0: ActivityRecord{72715644 u0 com.google.android.googlequicksearchbox/.InternalGoogleAppActivityEntrypoint t1572}
      * Hist  #1: ActivityRecord{209196590 u0 com.google.android.apps.nexuslauncher/.NexusLauncherActivity t2}
    * Hist  #1: ActivityRecord{116070116 u0 com.google.android.settings.intelligence/.modules.search.SearchActivity t1571}
    * Hist  #0: ActivityRecord{228004552 u0 com.android.settings/.homepage.SettingsHomepageActivity t1571 f}
    * Hist #0: ActivityRecord{5a1 u0 com.android.mms/.ConversationList t9}";

    #[test]
    fn keys_follow_a_screen_of_another_package_only_within_the_apps_task() {
        let settings_search = "com.google.android.settings.intelligence";
        assert!(same_app(
            ACTIVITIES,
            "com.android.settings",
            settings_search
        ));
        assert!(!same_app(
            ACTIVITIES,
            "com.android.settings",
            "com.android.mms"
        ));
        assert!(!same_app(
            ACTIVITIES,
            "dev.phonedriver.testbed",
            settings_search
        ));
        let (launcher, google) = LAUNCHER_SEARCH;
        assert!(same_app(ACTIVITIES, launcher, google));
        assert!(!same_app(ACTIVITIES, google, "com.android.mms"));
    }

    /// A phone on MagicOS (Android 13) closes the record's name before the rest, and the task id comes later.
    const BRACE_FIRST: &str = "    * Hist  #0: ActivityRecord{6d196b4 u0 com.android.settings/.SearchOpenToExternal} mVisible=false mOccludesParent=true t1226 mode=fullscreen boundsRect(0, 0 - 1080, 2388)}
    * Hist  #0: ActivityRecord{82897fe u0 dev.phonedriver.testbed/.MainActivity} mVisible=false mOccludesParent=true t1225 mode=fullscreen boundsRect(0, 0 - 1080, 2388)}
    * Hist  #1: ActivityRecord{5a2 u0 com.example.search/.SearchActivity} mVisible=false mOccludesParent=false t1197 mode=fullscreen boundsRect(0, 0 - 1080, 2388)}
    * Hist  #0: ActivityRecord{5a3 u0 com.example.shop/.Main} mVisible=false mOccludesParent=true t1197 mode=fullscreen boundsRect(0, 0 - 1080, 2388)}";

    #[test]
    fn a_record_with_its_task_after_the_closing_brace_is_judged_by_that_task() {
        let testbed = "dev.phonedriver.testbed";
        assert!(!same_app(BRACE_FIRST, testbed, "com.android.settings"));
        assert!(same_app(
            BRACE_FIRST,
            "com.example.shop",
            "com.example.search"
        ));
        assert!(!same_app(
            "    * Hist  #0: ActivityRecord{1 u0 a.one/.A} mVisible=true
    * Hist  #0: ActivityRecord{2 u0 b.two/.B} mVisible=true",
            "a.one",
            "b.two"
        ));
    }
}
