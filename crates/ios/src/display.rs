//! What an iOS 27 device says about its display, and how a point on the screen as the person sees it becomes a
//! point on the touch panel (architecture 7.2, decision D139).
//!
//! The rules and the measurements behind them are from the notes of DIYgod/pinky (Apache-2.0, commit `f7b64a5e`,
//! `internal/driver/ios/display_info.go` and `docs/notes/ios.md`), taken on an iPhone 13 mini and an iPad Pro
//! 11-inch on iOS 27.0.1.

use idevice::xpc::{Dictionary, XPCObject};
use idevice::{IdeviceError, ReadWrite, RemoteXpcClient};
use phonedriver_core::geometry::{Point, Size};

pub const SERVICE: &str = "com.apple.coredevice.deviceinfo";
const FEATURE: &str = "com.apple.coredevice.feature.getdisplayinfo";
/// The CoreDevice version Xcode 27 names in each request.
const CORE_DEVICE_VERSION: [u64; 2] = [629, 3];
const PANEL: f32 = 65536.0;

/// The device's own display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Display {
    /// The panel's frame in pixels. It is the same however the device is held: 1125 by 2436 on an iPhone 13 mini,
    /// 2388 by 1668 on an iPad Pro 11-inch, whose panel is mounted on its side.
    pub panel: (u32, u32),
    /// Pixels per point.
    pub scale: f32,
    /// Quarter turns clockwise that make the panel's picture upright for the person: `currentOrientation`.
    pub turn: u8,
    /// `nativeOrientation`: quarter turns between the panel's frame and the frame of the device held the usual way
    /// up, which is the frame the touch panel reports in.
    pub native: u8,
}

fn quarters(value: Option<&plist::Value>) -> Option<u8> {
    match value?.as_string()? {
        "rot0" => Some(0),
        "rot90" => Some(1),
        "rot180" => Some(2),
        "rot270" => Some(3),
        _ => None,
    }
}

fn number(value: &plist::Value) -> Option<f64> {
    value
        .as_real()
        .or_else(|| value.as_signed_integer().map(|n| n as f64))
        .or_else(|| value.as_unsigned_integer().map(|n| n as f64))
}

/// `type` is a string on some builds and a map with one key on others.
fn kind(display: &plist::Dictionary) -> Option<&str> {
    match display.get("type")? {
        plist::Value::String(kind) => Some(kind),
        plist::Value::Dictionary(kind) => kind.keys().next().map(String::as_str),
        _ => None,
    }
}

impl Display {
    /// The device's own display in a `getdisplayinfo` reply: the integrated one, and not the wireless display the
    /// device makes for the stream it sends us.
    pub fn parse(reply: &plist::Value) -> Option<Display> {
        let displays = reply.as_dictionary()?.get("displays")?.as_array()?;
        let own = |d: &&plist::Dictionary| {
            d.get("external").and_then(plist::Value::as_boolean) != Some(true)
                && kind(d).is_none_or(|kind| kind == "integrated")
        };
        let display = displays
            .iter()
            .filter_map(plist::Value::as_dictionary)
            .filter(own)
            .max_by_key(|d| d.get("primary").and_then(plist::Value::as_boolean) == Some(true))?;
        let size = display.get("bounds")?.as_array()?.get(1)?.as_array()?;
        let (w, h) = (number(size.first()?)?, number(size.get(1)?)?);
        let scale = number(display.get("pointScale")?)? as f32;
        (w >= 1.0 && h >= 1.0 && scale > 0.0).then_some(Display {
            panel: (w as u32, h as u32),
            scale,
            turn: quarters(display.get("currentOrientation"))?,
            native: quarters(display.get("nativeOrientation"))?,
        })
    }

    /// The screen as the person sees it, in pixels.
    fn upright(&self) -> (u32, u32) {
        match self.turn % 2 {
            0 => self.panel,
            _ => (self.panel.1, self.panel.0),
        }
    }

    /// The screen as the person sees it, in points.
    pub fn screen(&self) -> Size {
        let (w, h) = self.upright();
        Size {
            w: w as f32 / self.scale,
            h: h as f32 / self.scale,
        }
    }

    /// Where a point of the upright screen lies on the touch panel, whose axes run 0 to 65535 in the frame of the
    /// device held the usual way up. That frame is the panel's frame turned by `native`, so the point is turned
    /// back by both turns and lands on the middle of its pixel. On an iPad held the usual way up the two cancel
    /// (`rot270` and `rot90`), which is why its taps landed before the turns were read.
    pub fn panel_point(&self, p: Point) -> (u16, u16) {
        let (w, h) = self.upright();
        let pixel =
            |v: f32, extent: u32| ((v * self.scale).floor().max(0.0) as u32).min(extent - 1);
        let (x, y) = (pixel(p.x, w), pixel(p.y, h));
        let (x, y, w, h) = match (4 - (self.native + self.turn) % 4) % 4 {
            0 => (x, y, w, h),
            1 => (h - 1 - y, x, h, w),
            2 => (w - 1 - x, h - 1 - y, w, h),
            _ => (y, w - 1 - x, h, w),
        };
        let unit = |v: u32, extent: u32| ((2 * v + 1) as f32 * PANEL / (2 * extent) as f32) as u16;
        (unit(x, w), unit(y, h))
    }
}

fn version() -> Dictionary {
    let mut version = Dictionary::new();
    version.insert(
        "originalComponentsCount".into(),
        XPCObject::Int64(CORE_DEVICE_VERSION.len() as i64),
    );
    version.insert(
        "components".into(),
        XPCObject::Array(CORE_DEVICE_VERSION.map(XPCObject::UInt64).to_vec()),
    );
    version.insert(
        "stringValue".into(),
        XPCObject::String(CORE_DEVICE_VERSION.map(|n| n.to_string()).join(".")),
    );
    version
}

/// A CoreDevice request for `feature` with no input. It names protocol version 2 as Xcode does: Pinky's notes say
/// the display services refuse the older one, and idevice's own `invoke` names 0.
fn request(feature: &str) -> Dictionary {
    let id = || XPCObject::String(uuid::Uuid::new_v4().to_string().to_uppercase());
    let mut request = Dictionary::new();
    request.insert(
        "CoreDevice.CoreDeviceDDIProtocolVersion".into(),
        XPCObject::Int64(2),
    );
    request.insert("CoreDevice.action".into(), Dictionary::new().into());
    request.insert("CoreDevice.coreDeviceVersion".into(), version().into());
    request.insert("CoreDevice.deviceIdentifier".into(), id());
    request.insert(
        "CoreDevice.featureIdentifier".into(),
        XPCObject::String(feature.into()),
    );
    request.insert("CoreDevice.input".into(), Dictionary::new().into());
    request.insert("CoreDevice.invocationIdentifier".into(), id());
    request
}

/// The connection to the device's display info service.
pub struct DisplayInfo<R: ReadWrite> {
    client: RemoteXpcClient<R>,
}

impl<R: ReadWrite> DisplayInfo<R> {
    pub async fn new(stream: R) -> Result<Self, IdeviceError> {
        let mut client = RemoteXpcClient::new(stream).await?;
        client.do_handshake().await?;
        Ok(DisplayInfo { client })
    }

    /// Asks the device for its displays. `None` when the reply holds no display of the device's own.
    pub async fn read(&mut self) -> Result<Option<Display>, IdeviceError> {
        self.client.send_object(request(FEATURE), true).await?;
        let reply = self.client.recv().await?;
        Ok(reply
            .as_dictionary()
            .and_then(|reply| reply.get("CoreDevice.output"))
            .and_then(Display::parse))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(w: u32, h: u32) -> plist::Value {
        let pair = |a: u32, b: u32| {
            plist::Value::Array(vec![
                plist::Value::Integer(a.into()),
                plist::Value::Integer(b.into()),
            ])
        };
        plist::Value::Array(vec![pair(0, 0), pair(w, h)])
    }

    fn display(w: u32, h: u32, scale: f64, current: &str, native: &str) -> plist::Dictionary {
        let mut d = plist::Dictionary::new();
        d.insert("bounds".into(), rect(w, h));
        d.insert("pointScale".into(), plist::Value::Real(scale));
        d.insert("currentOrientation".into(), current.into());
        d.insert("nativeOrientation".into(), native.into());
        d.insert("primary".into(), true.into());
        d.insert("external".into(), false.into());
        d.insert("type".into(), "integrated".into());
        d
    }

    fn reply(displays: Vec<plist::Dictionary>) -> plist::Value {
        let mut root = plist::Dictionary::new();
        root.insert(
            "displays".into(),
            plist::Value::Array(displays.into_iter().map(plist::Value::Dictionary).collect()),
        );
        plist::Value::Dictionary(root)
    }

    fn mini(current: &str) -> Display {
        Display::parse(&reply(vec![display(1125, 2436, 3.0, current, "rot0")])).unwrap()
    }

    fn ipad(current: &str) -> Display {
        Display::parse(&reply(vec![display(2388, 1668, 2.0, current, "rot270")])).unwrap()
    }

    fn near(got: (u16, u16), want: (f32, f32)) -> bool {
        (f32::from(got.0) - want.0 * PANEL).abs() < 40.0
            && (f32::from(got.1) - want.1 * PANEL).abs() < 40.0
    }

    #[test]
    fn a_reply_gives_the_panel_its_scale_and_both_turns() {
        assert_eq!(
            mini("rot270"),
            Display {
                panel: (1125, 2436),
                scale: 3.0,
                turn: 3,
                native: 0
            }
        );
        assert_eq!(
            ipad("rot90"),
            Display {
                panel: (2388, 1668),
                scale: 2.0,
                turn: 1,
                native: 3
            }
        );
    }

    /// The device makes a wireless display, id 2, for the stream it sends, and an iPad can have a monitor.
    #[test]
    fn the_stream_s_own_display_and_a_monitor_are_not_the_device_s() {
        let mut stream = display(1920, 1080, 1.0, "rot0", "rot0");
        stream.insert("type".into(), "wireless".into());
        stream.insert("primary".into(), false.into());
        let mut monitor = display(3840, 2160, 2.0, "rot0", "rot0");
        monitor.insert("external".into(), true.into());
        let mut typed = plist::Dictionary::new();
        typed.insert("external".into(), plist::Dictionary::new().into());
        monitor.insert("type".into(), typed.into());
        let own = display(1125, 2436, 3.0, "rot0", "rot0");
        let found = Display::parse(&reply(vec![stream.clone(), monitor.clone(), own])).unwrap();
        assert_eq!(found.panel, (1125, 2436));
        assert_eq!(Display::parse(&reply(vec![stream, monitor])), None);
        assert_eq!(Display::parse(&reply(vec![])), None);
    }

    #[test]
    fn a_display_with_no_orientation_or_size_is_not_read() {
        let mut missing = display(1125, 2436, 3.0, "rot0", "rot0");
        missing.remove("currentOrientation");
        assert_eq!(Display::parse(&reply(vec![missing])), None);
        let odd = display(1125, 2436, 3.0, "sideways", "rot0");
        assert_eq!(Display::parse(&reply(vec![odd])), None);
        let flat = display(0, 2436, 3.0, "rot0", "rot0");
        assert_eq!(Display::parse(&reply(vec![flat])), None);
    }

    #[test]
    fn the_screen_is_the_panel_in_points_with_its_sides_swapped_on_its_side() {
        assert_eq!(mini("rot0").screen(), Size { w: 375.0, h: 812.0 });
        assert_eq!(mini("rot90").screen(), Size { w: 812.0, h: 375.0 });
        assert_eq!(
            ipad("rot90").screen(),
            Size {
                w: 834.0,
                h: 1194.0
            }
        );
        assert_eq!(
            ipad("rot0").screen(),
            Size {
                w: 1194.0,
                h: 834.0
            }
        );
    }

    #[test]
    fn an_upright_iphone_and_an_ipad_held_the_usual_way_up_take_points_as_they_are() {
        for (d, screen) in [
            (mini("rot0"), mini("rot0").screen()),
            (ipad("rot90"), ipad("rot90").screen()),
        ] {
            for (fx, fy) in [(0.1, 0.2), (0.5, 0.5), (0.9, 0.75)] {
                let p = Point {
                    x: screen.w * fx,
                    y: screen.h * fy,
                };
                assert!(
                    near(d.panel_point(p), (fx, fy)),
                    "{d:?} {p:?}: {:?}",
                    d.panel_point(p)
                );
            }
        }
    }

    /// Turned counterclockwise, the corner of the panel that was at the top right is at the person's top left.
    #[test]
    fn an_iphone_on_its_side_turns_the_point_back_onto_the_panel() {
        let left = mini("rot270");
        let screen = left.screen();
        let at = |fx: f32, fy: f32| {
            left.panel_point(Point {
                x: screen.w * fx,
                y: screen.h * fy,
            })
        };
        assert!(near(at(0.0, 0.0), (1.0, 0.0)), "{:?}", at(0.0, 0.0));
        assert!(near(at(1.0, 0.0), (1.0, 1.0)), "{:?}", at(1.0, 0.0));
        assert!(near(at(0.25, 0.8), (0.2, 0.25)), "{:?}", at(0.25, 0.8));
        let right = mini("rot90");
        let at = |fx: f32, fy: f32| {
            right.panel_point(Point {
                x: screen.w * fx,
                y: screen.h * fy,
            })
        };
        assert!(near(at(0.0, 0.0), (0.0, 1.0)), "{:?}", at(0.0, 0.0));
        assert!(near(at(0.25, 0.8), (0.8, 0.75)), "{:?}", at(0.25, 0.8));
    }

    #[test]
    fn an_ipad_upside_down_or_on_its_side_turns_by_both_turns() {
        let down = ipad("rot270");
        let screen = down.screen();
        let p = Point {
            x: screen.w * 0.25,
            y: screen.h * 0.8,
        };
        assert!(
            near(down.panel_point(p), (0.75, 0.2)),
            "{:?}",
            down.panel_point(p)
        );
        let side = ipad("rot0");
        let screen = side.screen();
        let p = Point {
            x: screen.w * 0.25,
            y: screen.h * 0.8,
        };
        assert!(
            near(side.panel_point(p), (0.2, 0.25)),
            "{:?}",
            side.panel_point(p)
        );
    }

    #[test]
    fn a_point_off_the_screen_lands_on_its_edge() {
        let d = mini("rot0");
        assert_eq!(
            d.panel_point(Point {
                x: -10.0,
                y: 5000.0
            }),
            (29, 65522)
        );
    }

    #[test]
    fn a_request_names_the_feature_and_the_protocol_xcode_speaks() {
        let request = request(FEATURE);
        assert_eq!(
            request.get("CoreDevice.featureIdentifier"),
            Some(&XPCObject::String(FEATURE.into()))
        );
        assert_eq!(
            request.get("CoreDevice.CoreDeviceDDIProtocolVersion"),
            Some(&XPCObject::Int64(2))
        );
        let version = request.get("CoreDevice.coreDeviceVersion").unwrap();
        let XPCObject::Dictionary(version) = version else {
            panic!("{version:?}");
        };
        assert_eq!(
            version.get("stringValue"),
            Some(&XPCObject::String("629.3".into()))
        );
    }
}
