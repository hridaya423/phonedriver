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
fn a_search_for_either_of_two_names_does_not_fling_through_a_sorted_list() {
    use phonedriver_core::geometry::Scale;
    use phonedriver_core::raw::RawTree;
    use phonedriver_core::refs::RefTable;
    use phonedriver_core::render::Header;
    let rows: Vec<String> = ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]
        .iter()
        .enumerate()
        .map(|(i, l)| {
            format!(
                r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{l}","b":[0,{},400,{}],"f":"vVe","a":["tap"]}}"#,
                i * 50,
                i * 50 + 40
            )
        })
        .collect();
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,400,800],"f":"vVeS","a":["scroll_fwd"]}},{}]}}"#,
        rows.join(",")
    );
    let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
    let nodes = phonedriver_core::prune::prune(&tree);
    let refs = RefTable::default().assign(&tree, &nodes);
    let now = Rendered::build(nodes, &refs, Header::default());
    let list = Some(now.elements[0].r#ref);
    let text = |t: &str| Target::Text {
        text: t.into(),
        role: None,
    };
    assert_eq!(
        sorted_distance(&text("Zulu"), &now, Direction::Down, list),
        Some((false, true))
    );
    assert_eq!(
        sorted_distance(&text("Zulu|Alpha"), &now, Direction::Down, list),
        None
    );
}

#[test]
fn a_search_field_waits_for_its_results_and_a_form_field_does_not() {
    use phonedriver_core::geometry::Scale;
    use phonedriver_core::refs::RefTable;
    use phonedriver_core::render::Header;
    let mut table = RefTable::default();
    let mut screen = |hint: &str, text: &str, rows: &[&str]| {
        let mut nodes = vec![
            r#"{"p":-1,"w":1,"cls":"android.widget.ImageButton","desc":"Back","b":[0,0,50,50],"n":"back","f":"vVe","a":["tap"]}"#.to_string(),
            format!(
                r#"{{"p":-1,"w":1,"cls":"android.widget.EditText","text":"{text}","hint":"{hint}","b":[50,0,350,50],"n":"field","f":"vVeE","a":["tap","set_text"]}}"#
            ),
        ];
        for (i, row) in rows.iter().enumerate() {
            let y = 60 + i * 60;
            nodes.push(format!(
                r#"{{"p":-1,"w":1,"cls":"android.widget.Button","text":"{row}","b":[0,{y},400,{}],"n":"{row}","f":"vVe","a":["tap"]}}"#,
                y + 50
            ));
        }
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let pruned = phonedriver_core::prune::prune(&tree);
        let refs = table.assign(&tree, &pruned);
        Rendered::build(pruned, &refs, Header::default())
    };
    let field = |r: &Rendered| {
        r.elements
            .iter()
            .find(|e| e.role.is_text_entry())
            .unwrap()
            .r#ref
    };
    let empty = screen("Search for a city", "", &[]);
    let typed = screen("Search for a city", "Tokyo", &["Clear text"]);
    let answered = screen(
        "Search for a city",
        "Tokyo",
        &["Clear text", "Tokyo, Japan", "Yokohama, Japan"],
    );
    assert!(search_unanswered(Some(&empty), &typed, field(&typed)));
    assert!(!search_unanswered(
        Some(&empty),
        &answered,
        field(&answered)
    ));
    let other = screen(
        "Search for a city",
        "Osaka",
        &["Clear text", "Tokyo, Japan", "Yokohama, Japan"],
    );
    assert!(search_unanswered(Some(&answered), &other, field(&other)));
    let one = screen(
        "Search for a city",
        "Tokyo",
        &["Clear text", "Results for Tokyo"],
    );
    let next = screen(
        "Search for a city",
        "Osaka",
        &["Clear text", "Results for Osaka"],
    );
    assert!(
        !search_unanswered(Some(&one), &next, field(&next)),
        "a field that held a search already had its clear button, so one new row is the answer"
    );
    let form = screen("Email", "", &[]);
    let filled = screen("Email", "a@b.c", &[]);
    assert!(!search_unanswered(Some(&form), &filled, field(&filled)));
}

#[test]
fn a_missing_app_is_answered_with_the_persons_apps_first_and_not_the_whole_system() {
    let mut installed = apps(&[("Testbed", "dev.example.testbed")]);
    for i in 0..30 {
        installed.push(App {
            id: AppId(format!("com.apple.poster{i}")),
            name: format!("Poster {i:02}"),
            system: true,
        });
    }
    let Err(Error::NoApp {
        installed: shown, ..
    }) = find_app(&installed, "Nonexistent")
    else {
        panic!("found");
    };
    assert_eq!(shown[0], "Testbed", "{shown:?}");
    assert_eq!(shown.len(), NO_APP_SHOWN + 1, "{shown:?}");
    assert!(
        shown.last().unwrap().starts_with("and 19 more"),
        "{shown:?}"
    );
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
