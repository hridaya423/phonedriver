use super::*;
use phonedriver_core::device::{App, AppId};

fn apps(names: &[(&str, &str)]) -> Vec<App> {
    names
        .iter()
        .map(|(name, id)| App {
            id: AppId(id.to_string()),
            name: name.to_string(),
            system: false,
        })
        .collect()
}

#[test]
fn an_app_asked_for_with_its_maker_in_front_is_found() {
    let installed = apps(&[
        ("Play Store", "com.android.vending"),
        ("Google", "com.google.android.googlequicksearchbox"),
        ("Chrome", "com.android.chrome"),
        ("Google TV", "com.google.android.videos"),
    ]);
    let id = |q: &str| find_app(&installed, q).map(|a| a.id.0.clone());
    assert_eq!(id("Google Play Store").unwrap(), "com.android.vending");
    assert_eq!(id("Google Chrome").unwrap(), "com.android.chrome");
    assert!(matches!(id("Store"), Ok(i) if i == "com.android.vending"));
    assert!(id("Google Maps").is_err());
}
