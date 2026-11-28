use phonedriver_core::element::{Actions, Element};
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::refs::RefTable;
use phonedriver_core::render::{Header, Rendered};
use phonedriver_video::marks::unlabeled_strip;

fn fixture(name: &str) -> Rendered {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../core/tests/fixtures/android"
    );
    let json = std::fs::read_to_string(format!("{dir}/{name}.json")).unwrap();
    let at = json.find("\"density\":").unwrap() + "\"density\":".len();
    let density: f32 = json[at..]
        .trim_start()
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let tree = RawTree::from_android_json(&json, Scale { density }).unwrap();
    let nodes = phonedriver_core::prune::prune(&tree);
    let refs = RefTable::default().assign(&tree, &nodes);
    Rendered::build(nodes, &refs, Header::default())
}

fn pixels(png: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut r = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let i = r.next_frame(&mut buf).unwrap();
    (i.width, i.height, buf[..i.buffer_size()].to_vec())
}

#[test]
fn seven_controls_of_a_real_screen_make_the_strip_that_was_looked_at() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../core/tests/fixtures/android"
    );
    let screen = fixture("testbed_taps");
    let shot = std::fs::read(format!("{dir}/testbed_taps.png")).unwrap();
    let controls: Vec<&Element> = screen
        .elements
        .iter()
        .filter(|e| e.actions.contains(Actions::TAP))
        .take(7)
        .collect();
    let strip = unlabeled_strip(&shot, &controls).unwrap().unwrap();
    assert_eq!(
        strip
            .refs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["e2", "e3", "e4", "e5", "e6", "e7", "e8"]
    );
    let golden = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/strip_testbed_taps.png"
    ))
    .unwrap();
    assert_eq!(
        pixels(&strip.png),
        pixels(&golden),
        "the strip changed: look at it before replacing the golden file"
    );
    assert!(
        u64::from(strip.width) * u64::from(strip.height) < 411 * 923 / 4,
        "{}x{}",
        strip.width,
        strip.height
    );
}

#[test]
fn controls_with_no_pixel_in_the_picture_are_left_out_and_none_left_is_no_strip() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../core/tests/fixtures/android"
    );
    let screen = fixture("testbed_taps");
    let shot = std::fs::read(format!("{dir}/testbed_taps.png")).unwrap();
    let mut off: Vec<Element> = screen.elements.iter().take(3).cloned().collect();
    for e in &mut off {
        e.bounds.x = 5000.0;
    }
    let off: Vec<&Element> = off.iter().collect();
    assert_eq!(unlabeled_strip(&shot, &off).unwrap(), None);
    assert_eq!(unlabeled_strip(&shot, &[]).unwrap(), None);
}
