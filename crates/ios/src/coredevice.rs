//! `CoreDevice`: the `Device` port over the developer services of an iOS 27 device, nothing installed on it
//! (architecture 7.2).

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use futures::TryStreamExt;
use idevice::core_device::{
    AppListEntry, AppServiceClient, ButtonState, CallInfoBlob, DisplayServiceClient, HidSurface,
    IndigoHidClient, MainKeyboardService, Orientation, OrientationServiceClient, OrientationState,
    ReportBlock, RotationDirection, RtpPacket, UniversalHidServiceClient, build_frame_ack,
    build_keyframe_request, build_liveness, build_rctl, build_screen_audio_offer,
    build_screen_video_offer, build_start_audio_parameters, build_start_video_parameters, is_rtcp,
};
use idevice::tcp::handle::UdpSocketHandle;
use idevice::{IdeviceError, ReadWrite, RemoteXpcClient};
use phonedriver_core::device::{
    App, AppId, Button, Capabilities, ClipboardOp, Device, DeviceEvent, DeviceInfo, FrameRef,
    Gesture, Image, ImageFormat, Key, Quality, Result, TextInput, Url,
};
use phonedriver_core::element::Role;
use phonedriver_core::error::{Error, Op};
use phonedriver_core::geometry::{Rect, Size};
use phonedriver_core::raw::{RawTree, RawWindow};
use phonedriver_video::frame_store::FrameStore;
use phonedriver_video::image::{encode_png, scaled_size};
use phonedriver_video::receive::{Pacing, Signal, decode_stream};
use tokio::sync::{Mutex, broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::display::{self, Display, DisplayInfo};
use crate::hid;
use crate::meters::{self, Used};
use crate::pasteboard::{self, Held, Pasteboard};
use crate::rax;
use crate::touch::{self, MOD_GUI, MOD_SHIFT, USAGE_V};
use crate::transport::Link;
use crate::transport::{self, Attached, Tunnel};
use crate::{map, offer};

type Socket = Box<dyn ReadWrite>;

const CLIENT_SUPPORTED_FEATURES: u64 = 140;
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(5);
const RTCP_INTERVAL: Duration = Duration::from_secs(1);
const RCTL_INTERVAL: Duration = Duration::from_millis(50);
const EVENT_BACKLOG: usize = 16;
const DATAGRAM_QUEUE: usize = 512;
const ORIENTATION_SERVICE: &str = "com.apple.coredevice.devicecontrol";
const KEY_HOLD: Duration = Duration::from_millis(25);
/// Between the keyboard's reports, which are stamped in the device's own ticks (decision D757).
const KEY_STEP: Duration = Duration::from_millis(12);
const HID_USAGE_PAGE_CONSUMER: u64 = 0x0C;
/// What a read of the element tree may take before it returns what it has: DIYgod/pinky's limits, set after walks
/// of 0.2 to 0.3 s on a cable and 1.7 to 2.3 s over Wi-Fi, where each element is a round trip.
const TREE_WITHIN_CABLE: Duration = Duration::from_secs(4);
const TREE_WITHIN_WIFI: Duration = Duration::from_secs(8);
/// After the accessibility service failed it is left alone this long (Pinky's 30 s): an iPad left every new
/// connection unanswered for minutes while its screen and input worked.
const TREE_RETRY_AFTER: Duration = Duration::from_secs(30);
const TREE_RETRY_SOON: Duration = Duration::from_secs(3);
/// The accessibility session is closed after this long without a read (Pinky's 90 s): while one is open the device
/// keeps its accessibility runtime up and builds a tree of up to 1.7 MB after every change, and an idle phone turned
/// sluggish.
const TREE_IDLE: Duration = Duration::from_secs(90);
/// iOS attaches a new keyboard on its own time and says nothing when it is done; a Shift sent before that stays
/// latched (Pinky and pymobiledevice3 both wait 300 ms).
const KEYBOARD_ATTACH: Duration = Duration::from_millis(300);
/// A connection's first keyboard takes longer: at 300 ms its text came out as "HELLO World" in 4 of 18 new daemons
/// on an iPhone 13 Pro Max (iOS 27.0.1), at 800 ms and more in none of 19. Later keyboards of the same connection did
/// not latch at 300 ms.
const FIRST_KEYBOARD_ATTACH: Duration = Duration::from_millis(800);
/// A full read of the pasteboard stalls for about a minute when an app lists a type it cannot produce
/// (pymobiledevice3 saw it with Notes); Pinky gives it 3 s.
const HOLD_WITHIN: Duration = Duration::from_secs(3);
/// How long a paste may take to show in the focused field before the clipboard is put back anyway, and how long
/// to wait when the field cannot be read (Pinky's 1.5 s and 0.5 s; it saw pastes confirmed in 0.1 to 0.36 s).
const PASTE_SHOWS_WITHIN: Duration = Duration::from_millis(1500);
const PASTE_UNSEEN_WAIT: Duration = Duration::from_millis(500);
const PASTE_LOOK_EVERY: Duration = Duration::from_millis(100);
const SPRINGBOARD: &str = "/SpringBoard.app/SpringBoard";
const SPRINGBOARD_BUNDLE: &str = "com.apple.springboard";
/// How long a read waits for the app an action sent away to leave the front. On the test iPhone the service said
/// SpringBoard came in front 1.1 s after each home press (11 of 11, iOS 27.0.1).
const LEAVING_WITHIN: Duration = Duration::from_secs(3);
/// What a request to the app service may take, dialling included. Healthy, a process list took 0.1 to 0.4 s on an
/// iPhone 13 Pro Max (iOS 27.0.1, 2026-11-29); on the same phone `listapps` went unanswered for minutes, Xcode's
/// `devicectl device info apps` with it, and every request after it waited in the same queue.
const APPS_WITHIN: Duration = Duration::from_secs(5);
/// After a request went unanswered the app service is left alone this long, as the accessibility service is, and
/// twice as long after each further one in a row, up to `APPS_LONGEST_ALONE`: on that iPhone it stayed silent for
/// over 45 minutes, and each try costs a read `APPS_WITHIN`.
const APPS_RETRY_AFTER: Duration = TREE_RETRY_AFTER;
const APPS_LONGEST_ALONE: Duration = Duration::from_secs(480);
const APP_SERVICE: &str = "com.apple.coredevice.appservice";

/// A gesture is sent in the frame of a display that was read no longer ago than this: an iPad turns its home
/// screen too, and a tap mapped for the other way up lands somewhere else.
const DISPLAY_FRESH: Duration = Duration::from_secs(1);

/// The consumer-page usage of a button the HID service presses. Back is not one: `back` reads the screen for the
/// app's own back control, and a `button(Back)` that called it looped with `Device::back`'s default until the stack
/// overflowed (the test iPhone, `press back` and `press hide-keyboard`, decision D267).
fn button_usage(b: Button) -> Result<u64> {
    Ok(match b {
        Button::Home => 0x40,
        Button::Lock => 0x30,
        Button::VolumeUp => 0xE9,
        Button::VolumeDown => 0xEA,
        _ => {
            return Err(Error::Unsupported {
                op: Op::Button,
                reason: "iOS has no such button",
            });
        }
    })
}

#[derive(Default)]
struct Keyboard {
    /// The virtual keyboard while it is attached, and the surface its reports go to.
    service: Option<(MainKeyboardService, u64)>,
    attached_before: bool,
}

impl Keyboard {
    /// How long the keyboard just made is given before its first report.
    fn attach_wait(&mut self) -> Duration {
        match std::mem::replace(&mut self.attached_before, true) {
            false => FIRST_KEYBOARD_ATTACH,
            true => KEYBOARD_ATTACH,
        }
    }
}

/// The display as it was last read, and when.
struct Shown {
    display: Display,
    at: Instant,
}

/// The accessibility session and what it has learned of the device's processes.
struct Reader {
    session: Option<rax::Session<Socket>>,
    used: Instant,
    failed: Option<Instant>,
    /// Reads in a row that failed.
    failures: u32,
    /// Bundle ids by process, `None` for a process that is no listed app.
    bundles: std::collections::HashMap<u64, Option<String>>,
    springboard: Option<u64>,
    /// Apps in front whose elements went unanswered while the service named them: when the last did, and how many
    /// reads of it in a row (decision D265).
    silent_apps: std::collections::HashMap<u64, (Instant, u32)>,
    /// The app whose read failed last, and its bundle id, until a read is answered.
    last_silent: Option<(u64, Option<String>)>,
    /// The app the last read found in front, and its bundle id.
    front: Option<(u64, Option<String>)>,
    /// The app an action of ours is sending to the background, and when (decision D274).
    leaving: Option<(u64, Instant)>,
}

impl Reader {
    fn new() -> Reader {
        Reader {
            session: None,
            used: Instant::now(),
            failed: None,
            failures: 0,
            bundles: Default::default(),
            springboard: None,
            silent_apps: Default::default(),
            last_silent: None,
            front: None,
            leaving: None,
        }
    }

    /// Called before an action that can send the app in front to the background: home, lock, or a launch of
    /// `arriving` (`fresh` when it ends the app first).
    fn mark_leaving(&mut self, arriving: Option<&str>, fresh: bool) {
        let Some((pid, bundle)) = &self.front else {
            return;
        };
        let bundle = bundle.as_deref();
        if bundle == Some(SPRINGBOARD_BUNDLE) || !fresh && arriving.is_some() && arriving == bundle
        {
            return;
        }
        self.leaving = Some((*pid, Instant::now()));
    }

    /// The service named `pid` as the app in front and then did not answer for its elements. Only that app rests,
    /// as the service does after its own failures: the test iPhone left the Testbed unread for 7 minutes while
    /// Settings read in 342 ms, and resting every app made Settings launch with no elements. A second app unread
    /// in a row, with no answer between, is the service gone silent.
    fn app_failed(&mut self, pid: u64, bundle: Option<String>) {
        if self
            .last_silent
            .as_ref()
            .is_some_and(|(other, _)| *other != pid)
        {
            self.fail();
        }
        let failures = self.silent_apps.get(&pid).map_or(0, |(_, n)| *n);
        self.silent_apps.insert(pid, (Instant::now(), failures + 1));
        self.last_silent = Some((pid, bundle));
    }

    /// Why the service gave nothing: on the test iPhone, the Testbed stopped with SIGSTOP in front was named, gave
    /// no elements, and from then on no session opened for any app until iOS ended it.
    fn service_unread(&self) -> Unread {
        match &self.last_silent {
            Some((_, bundle)) => Unread::Stalled {
                bundle: bundle.clone(),
            },
            None => Unread::Service,
        }
    }

    fn app_resting(&self, pid: u64) -> bool {
        self.silent_apps
            .get(&pid)
            .is_some_and(|(at, failures)| at.elapsed() < rest_after(*failures))
    }

    fn app_answered(&mut self, pid: u64) {
        self.answered();
        self.silent_apps.remove(&pid);
        self.last_silent = None;
    }

    /// Drops the session, whose next answer could be the one that came late, and what it knew of the device's
    /// processes, since a request for a process that is gone is never answered.
    fn fail(&mut self) {
        self.session = None;
        self.failed = Some(Instant::now());
        self.failures += 1;
        self.bundles.clear();
        self.springboard = None;
    }

    fn answered(&mut self) {
        self.used = Instant::now();
        self.failed = None;
        self.failures = 0;
    }

    /// Whether the service is left alone for now: after two failed reads in a row. One request went unanswered
    /// while the app in front left for the home screen, and the next read 1 s later was answered (the test iPhone,
    /// iOS 27.0.1); resting after that one left every read empty for 30 s.
    fn resting(&self) -> bool {
        self.failed
            .is_some_and(|at| at.elapsed() < rest_after(self.failures))
    }
}

fn rest_after(failures: u32) -> Duration {
    if failures > 1 {
        TREE_RETRY_AFTER
    } else {
        TREE_RETRY_SOON
    }
}

/// Why a read gave no elements: the service named the app in front and did not answer for its elements, or the
/// service itself did not answer (decision D265).
enum Unread {
    App {
        bundle: Option<String>,
    },
    /// The service answers nothing since the app in front stopped answering it.
    Stalled {
        bundle: Option<String>,
    },
    Service,
}

/// The connection to a service that can go silent, made when first needed.
struct Quiet<C> {
    client: Option<C>,
    silent_since: Option<Instant>,
    /// Requests in a row that went unanswered.
    silences: u32,
}

/// Why a request to a `Quiet` service gave nothing.
#[derive(Debug, PartialEq)]
enum Unanswered<E> {
    /// It did not answer in time now, or did not a little while ago and is left alone.
    Silent,
    Failed(E),
}

impl<C> Quiet<C> {
    fn new() -> Quiet<C> {
        Quiet {
            client: None,
            silent_since: None,
            silences: 0,
        }
    }

    /// Asks `call` of the connection, dialled first when there is none, and gives up after `within`. A request that
    /// failed drops the connection; one that went unanswered drops it too, since its late answer would be read as the
    /// next one's, and the service is left alone for a while.
    async fn ask<T, E, Fut>(
        &mut self,
        within: Duration,
        dial: impl Future<Output = std::result::Result<C, E>>,
        call: impl FnOnce(C) -> Fut,
    ) -> std::result::Result<T, Unanswered<E>>
    where
        Fut: Future<Output = (C, std::result::Result<T, E>)>,
    {
        let left_alone = APPS_RETRY_AFTER
            .saturating_mul(1 << self.silences.saturating_sub(1).min(16))
            .min(APPS_LONGEST_ALONE);
        if self
            .silent_since
            .is_some_and(|at| at.elapsed() < left_alone)
        {
            return Err(Unanswered::Silent);
        }
        let held = self.client.take();
        let asked = async {
            let client = match held {
                Some(client) => client,
                None => dial.await.map_err(Unanswered::Failed)?,
            };
            match call(client).await {
                (client, Ok(answer)) => Ok((client, answer)),
                (_, Err(e)) => Err(Unanswered::Failed(e)),
            }
        };
        match tokio::time::timeout(within, asked).await {
            Ok(Ok((client, answer))) => {
                self.client = Some(client);
                self.silent_since = None;
                self.silences = 0;
                Ok(answer)
            }
            Ok(Err(e)) => Err(e),
            Err(_) => {
                self.silent_since = Some(Instant::now());
                self.silences = self.silences.saturating_add(1);
                Err(Unanswered::Silent)
            }
        }
    }
}

pub struct CoreDevice {
    info: DeviceInfo,
    notice: Option<&'static str>,
    reader: Arc<Mutex<Reader>>,
    tree_within: Duration,
    shown: std::sync::Mutex<Shown>,
    /// The origin of every HID report's timestamp.
    started: Instant,
    turn: Arc<AtomicU8>,
    display_info: Mutex<DisplayInfo<Socket>>,
    store: Arc<FrameStore>,
    hid: Mutex<UniversalHidServiceClient<Socket>>,
    keyboard: Mutex<Keyboard>,
    indigo: Mutex<IndigoHidClient<Socket>>,
    pasteboard: Mutex<Option<Pasteboard<Socket>>>,
    apps: Mutex<Quiet<AppServiceClient<Socket>>>,
    events: broadcast::Sender<DeviceEvent>,
    ended: watch::Receiver<bool>,
    tasks: Vec<JoinHandle<()>>,
    tunnel: Tunnel,
    _display: DisplayServiceClient<Socket>,
}

fn call_info() -> CallInfoBlob {
    CallInfoBlob {
        call_id: 0,
        client_version: 1,
        device_type: "Mac17,7".into(),
        framework_version: "2205.3.1".into(),
        os_version: "25F71".into(),
        device_name: None,
        audio_device_uid: None,
    }
}

fn uuid_text() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

fn stream_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Transport {
        detail: format!("display stream {what}: {e}"),
    }
}

/// The line a session on this tier reads once when the tier was chosen for it (decision D261).
pub const CHOSEN: &str =
    "nothing installed, the experimental route: `phonedriver ios setup` installs the runner";

impl CoreDevice {
    /// Marks the tier as chosen for the person, because no runner could be had, rather than asked for.
    pub fn chosen(mut self) -> CoreDevice {
        self.notice = Some(CHOSEN);
        self
    }

    pub const CAPABILITIES: Capabilities = Capabilities::FRAMES
        .union(Capabilities::SCREENSHOT)
        .union(Capabilities::GESTURE)
        .union(Capabilities::MULTI_TOUCH)
        .union(Capabilities::KEY)
        .union(Capabilities::BUTTON)
        .union(Capabilities::TEXT_PASTE)
        .union(Capabilities::TEXT_KEYS)
        .union(Capabilities::CLIPBOARD)
        .union(Capabilities::APPS)
        .union(Capabilities::LAUNCH)
        .union(Capabilities::TREE)
        .union(Capabilities::LIVE_TREE)
        .union(Capabilities::FOREGROUND);

    /// Opens the tunnel, starts the stream and connects the services. The work runs on a blocking thread under
    /// `Handle::block_on` because rustc cannot prove the `Send` bound of idevice's `RsdService` futures for the
    /// daemon's `async_trait` caller ("implementation of `RsdService` is not general enough").
    pub async fn connect(device: &Attached, model: &str) -> Result<CoreDevice> {
        let (device, model) = (device.clone(), model.to_string());
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || handle.block_on(CoreDevice::open(&device, &model)))
            .await
            .map_err(|e| Error::Transport {
                detail: format!("the connect task failed: {e}"),
            })?
    }

    async fn open(device: &Attached, model: &str) -> Result<CoreDevice> {
        rax::log_exchanges_if_asked();
        let id = format!("ios:{}", device.udid);
        let lost = |e: idevice::IdeviceError| transport::classify(&id, &e);
        let mut tunnel = Tunnel::open(device).await.map_err(lost)?;
        let Tunnel { adapter, rsd } = &mut tunnel;

        let mut display = transport::rsd_client::<DisplayServiceClient<Socket>>(adapter, rsd)
            .await
            .map_err(lost)?;
        let audio = adapter
            .bind_udp(0)
            .await
            .map_err(|e| stream_error("audio socket", e))?;
        let video = Arc::new(
            adapter
                .bind_udp(0)
                .await
                .map_err(|e| stream_error("video socket", e))?,
        );
        let (host, peer) = (adapter.host_ip().to_string(), adapter.peer_ip().to_string());
        let session = uuid::Uuid::new_v4();
        let audio_offer = build_screen_audio_offer(&uuid_text(), &call_info()).map_err(lost)?;
        Box::pin(display.start_media_stream(build_start_audio_parameters(
            &host,
            audio.local_port(),
            &peer,
            50000,
            audio_offer,
            CLIENT_SUPPORTED_FEATURES,
            session,
        )))
        .await
        .map_err(lost)?;
        let our_ssrc = uuid::Uuid::new_v4().as_u128() as u32;
        let video_offer = offer::h264_only(
            &build_screen_video_offer(&uuid_text(), &call_info(), our_ssrc).map_err(lost)?,
        )?;
        let answer = Box::pin(display.start_media_stream(build_start_video_parameters(
            &host,
            video.local_port(),
            &peer,
            50001,
            video_offer,
            CLIENT_SUPPORTED_FEATURES,
            1,
            session,
        )))
        .await
        .map_err(lost)?;
        let device_port = answer
            .as_dictionary()
            .and_then(|d| d.get("connection"))
            .and_then(|c| c.as_dictionary())
            .and_then(|c| c.get("streamConfig"))
            .and_then(|c| c.as_dictionary())
            .and_then(|c| c.get("SourcePort"))
            .and_then(|p| p.as_signed_integer())
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| stream_error("answer", "no SourcePort"))?;

        let hid = transport::rsd_client::<UniversalHidServiceClient<Socket>>(adapter, rsd)
            .await
            .map_err(lost)?;
        let indigo = transport::rsd_client::<IndigoHidClient<Socket>>(adapter, rsd)
            .await
            .map_err(lost)?;

        let stream = transport::rsd_stream(adapter, rsd, display::SERVICE)
            .await
            .map_err(lost)?;
        let mut display_info = DisplayInfo::new(stream).await.map_err(lost)?;
        let shown = display_info.read().await.map_err(lost)?.ok_or_else(|| {
            stream_error("display info", "the device named no display of its own")
        })?;
        let turn = Arc::new(AtomicU8::new(shown.turn));
        let store = Arc::new(FrameStore::new(shown.scale));
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        let (ended_tx, ended) = watch::channel(false);
        let (datagrams, queue) = mpsc::channel::<Vec<u8>>(DATAGRAM_QUEUE);
        let (feedback, wanted) = mpsc::unbounded_channel::<Feedback>();
        let media_ssrc = Arc::new(AtomicU32::new(0));
        let highest_seq = Arc::new(AtomicU32::new(0));

        let decoder_store = store.clone();
        let decoder_feedback = feedback.clone();
        let decoder_turn = turn.clone();
        std::thread::spawn(move || {
            decode(
                queue,
                &decoder_store,
                shown.panel,
                &decoder_turn,
                &decoder_feedback,
            );
        });

        let mut tasks = Vec::new();
        {
            let (video, media_ssrc, highest_seq, events) = (
                video.clone(),
                media_ssrc.clone(),
                highest_seq.clone(),
                events.clone(),
            );
            tasks.push(tokio::spawn(async move {
                loop {
                    match video.recv().await {
                        Ok(dg) if is_rtcp(&dg.data) => {}
                        Ok(dg) => {
                            if let Some(p) = RtpPacket::parse(&dg.data) {
                                media_ssrc.store(p.ssrc, Ordering::Relaxed);
                                highest_seq.store(u32::from(p.sequence_number), Ordering::Relaxed);
                            }
                            if datagrams.send(dg.data).await.is_err() {
                                rax::log(format_args!("the video decoder stopped"));
                                break;
                            }
                        }
                        Err(e) => {
                            rax::log(format_args!("the video stream ended: {e}"));
                            break;
                        }
                    }
                }
                let _ = ended_tx.send(true);
                let _ = events.send(DeviceEvent::Gone);
            }));
        }
        tasks.push(tokio::spawn(rtcp(
            video,
            device_port,
            our_ssrc,
            media_ssrc,
            highest_seq,
            wanted,
        )));

        let reader = Arc::new(Mutex::new(Reader::new()));
        {
            let reader = reader.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::time::sleep(TREE_IDLE / 3).await;
                    let mut reader = reader.lock().await;
                    if reader.used.elapsed() >= TREE_IDLE
                        && let Some(session) = reader.session.take()
                    {
                        session.close().await;
                    }
                }
            }));
        }

        let mut first = store.subscribe();
        tokio::time::timeout(FIRST_FRAME_WAIT, first.wait_for(|f| f.seq > 0))
            .await
            .map_err(|_| Error::Timeout {
                waited_ms: FIRST_FRAME_WAIT.as_millis() as u32,
                condition: "the first video frame".into(),
            })?
            .map_err(|_| Error::DeviceGone { id: id.clone() })?;
        Ok(CoreDevice {
            notice: None,
            info: DeviceInfo {
                id,
                model: model.to_string(),
                os: "iOS 27".into(),
                screen: shown.screen(),
                density: shown.scale,
                capabilities: Self::CAPABILITIES,
            },
            reader,
            tree_within: match device.link {
                Link::Usb { .. } => TREE_WITHIN_CABLE,
                Link::Network { .. } => TREE_WITHIN_WIFI,
            },
            started: Instant::now(),
            shown: std::sync::Mutex::new(Shown {
                display: shown,
                at: Instant::now(),
            }),
            turn,
            display_info: Mutex::new(display_info),
            store,
            hid: Mutex::new(hid),
            keyboard: Mutex::new(Keyboard::default()),
            indigo: Mutex::new(indigo),
            pasteboard: Mutex::new(None),
            apps: Mutex::new(Quiet::new()),
            events,
            ended,
            tasks,
            tunnel,
            _display: display,
        })
    }

    /// The connection to the pasteboard service, made now when there is none.
    async fn dialed<'a>(
        &self,
        slot: &'a mut Option<Pasteboard<Socket>>,
    ) -> Result<&'a mut Pasteboard<Socket>> {
        if slot.is_none() {
            let lost = |e| transport::classify(&self.info.id, &e);
            let mut adapter = self.tunnel.adapter.clone();
            let stream = transport::rsd_stream(&mut adapter, &self.tunnel.rsd, pasteboard::SERVICE)
                .await
                .map_err(lost)?;
            *slot = Some(Pasteboard::new(stream).await.map_err(lost)?);
        }
        Ok(slot.as_mut().expect("made above"))
    }

    /// What the pasteboard holds, to put back after a paste. The device closes a connection that sat idle
    /// (Pinky's notes), so a failed read dials once more; one that still fails, or takes too long, leaves the
    /// pasteboard to be emptied after the paste, and its connection is dropped with the answer still to come.
    async fn hold(&self, slot: &mut Option<Pasteboard<Socket>>) -> Held {
        for _ in 0..2 {
            let Ok(pasteboard) = self.dialed(slot).await else {
                break;
            };
            match tokio::time::timeout(HOLD_WITHIN, pasteboard.hold()).await {
                Ok(Ok(held)) => return held,
                Ok(Err(_)) => *slot = None,
                Err(_) => {
                    *slot = None;
                    break;
                }
            }
        }
        Held::NotReadOut
    }

    /// What the focused field holds, when the accessibility service can say.
    async fn focused_value(&self) -> Option<String> {
        let mut reader = self.reader.lock().await;
        let session = self.session(&mut reader).await?;
        match session.focused_value().await {
            Ok(value) => {
                reader.used = Instant::now();
                value
            }
            Err(_) => {
                reader.fail();
                None
            }
        }
    }

    /// Waits for a paste to show in the focused field, which held `before`: the clipboard must not be put back
    /// before the app has read it, or the person's own clipboard is what gets pasted.
    async fn until_pasted(&self, before: Option<String>) {
        if before.is_none() {
            tokio::time::sleep(PASTE_UNSEEN_WAIT).await;
            return;
        }
        let started = Instant::now();
        while started.elapsed() < PASTE_SHOWS_WITHIN {
            tokio::time::sleep(PASTE_LOOK_EVERY).await;
            if self.focused_value().await != before {
                return;
            }
        }
    }

    /// Removes the virtual keyboard after the keys of one call: while one is attached iOS takes the device to have a
    /// hardware keyboard and hides the one on screen, for the person too.
    async fn put_keyboard_away(&self) {
        let mut keyboard = self.keyboard.lock().await;
        if let Some((mut service, _)) = keyboard.service.take() {
            let _ = self
                .hid
                .lock()
                .await
                .remove_main_keyboard(&mut service)
                .await;
        }
    }

    /// The open accessibility session, opened now when there is none and the service has not just failed. It rides
    /// the tunnel the stream is on: a second tunnel stopped the stream's frames (seen 2026-11-06 on an iPad). A
    /// session that can no longer be used (`rax::Session::interrupted`) is opened again.
    async fn session<'a>(&self, reader: &'a mut Reader) -> Option<&'a mut rax::Session<Socket>> {
        if reader.resting() {
            return None;
        }
        if reader.session.as_ref().is_some_and(|s| s.interrupted()) {
            reader.session = None;
        }
        if reader.session.is_none() {
            let mut adapter = self.tunnel.adapter.clone();
            let opened =
                match transport::rsd_stream(&mut adapter, &self.tunnel.rsd, rax::SERVICE).await {
                    Ok(stream) => rax::Session::open(stream).await.ok(),
                    Err(_) => None,
                };
            match opened {
                Some(session) => reader.session = Some(session),
                None => {
                    rax::log(format_args!("the session did not open"));
                    reader.fail()
                }
            }
        }
        reader.session.as_mut()
    }

    /// Looks `pid` up among the device's processes and apps, once, and SpringBoard with it.
    async fn learn(&self, reader: &mut Reader, pid: u64) {
        if reader.bundles.contains_key(&pid) && reader.springboard.is_some() {
            return;
        }
        let Ok(processes) = self
            .on_apps(|mut apps| async move {
                let answer = apps.list_processes().await;
                (apps, answer)
            })
            .await
        else {
            return;
        };
        let Ok(listed) = self
            .on_apps(|mut apps| async move {
                let answer = list_apps(&mut apps, true).await;
                (apps, answer)
            })
            .await
        else {
            return;
        };
        let folders: Vec<(String, String)> = listed
            .into_iter()
            .map(|a| (a.path, a.bundle_identifier))
            .collect();
        let executable = |pid: u64| {
            processes
                .iter()
                .find(|p| u64::from(p.pid) == pid)
                .and_then(|p| p.executable_url.as_ref())
                .map(|url| url.relative.as_str())
        };
        let bundle = executable(pid)
            .and_then(|at| rax::bundle_of(at, &folders))
            .map(str::to_string);
        reader.bundles.insert(pid, bundle);
        reader.springboard = processes
            .iter()
            .find(|p| {
                p.executable_url
                    .as_ref()
                    .is_some_and(|url| url.relative.ends_with(SPRINGBOARD))
            })
            .map(|p| u64::from(p.pid));
    }

    /// A snapshot as the runner replies with one: the app in front, and what SpringBoard shows over it as alerts.
    async fn read_elements(&self, screen: Size) -> std::result::Result<serde_json::Value, Unread> {
        let mut reader = self.reader.lock().await;
        if reader.resting() {
            rax::log(format_args!(
                "resting after {} failed reads",
                reader.failures
            ));
        }
        let mut leaving = reader
            .leaving
            .and_then(|(pid, at)| Some((pid, LEAVING_WITHIN.checked_sub(at.elapsed())?)));
        let until = std::time::Instant::now() + self.tree_within;
        let mut stopped = false;
        let (front, bundle, read) = loop {
            let Some(session) = self.session(&mut reader).await else {
                return Err(reader.service_unread());
            };
            let front = match leaving {
                Some((pid, within)) => session.front_after(pid, within).await,
                None => session.front().await,
            };
            let front = match front {
                Ok(front) => front,
                Err(e) => {
                    rax::log(format_args!("no app in front: {e}"));
                    reader.fail();
                    return Err(reader.service_unread());
                }
            };
            reader.leaving = None;
            self.learn(&mut reader, front.pid).await;
            let bundle = reader.bundles.get(&front.pid).cloned().flatten();
            rax::log(format_args!("front pid {} is {bundle:?}", front.pid));
            reader.front = Some((front.pid, bundle.clone()));
            if reader.app_resting(front.pid) {
                return Err(Unread::App { bundle });
            }
            let springboard = reader.springboard.filter(|pid| *pid != front.pid);
            let Some(session) = reader.session.as_mut() else {
                return Err(reader.service_unread());
            };
            let read = async {
                let app = session.walk(front, until).await?;
                let mut reply = rax::snapshot(&app, screen);
                if let Some(pid) = springboard
                    && let Some(over) = session.application(pid).await?
                {
                    let over = session.walk(over, until).await?;
                    reply["alerts"] = rax::alerts(&rax::nodes(&over, screen, true)).into();
                }
                Ok::<_, std::io::Error>(reply)
            };
            match read.await {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted && !stopped => {
                    rax::log(format_args!("read of pid {} stopped: {e}", front.pid));
                    stopped = true;
                    leaving = Some((front.pid, LEAVING_WITHIN));
                }
                read => break (front, bundle, read),
            }
        };
        match read {
            Ok(mut reply) => {
                reader.app_answered(front.pid);
                if let Some(bundle) = bundle {
                    reply["app"] = serde_json::json!({ "bundle_id": bundle });
                }
                Ok(reply)
            }
            Err(e) => {
                rax::log(format_args!("read of pid {} failed: {e}", front.pid));
                reader.app_failed(front.pid, bundle.clone());
                Err(match reader.resting() {
                    true => reader.service_unread(),
                    false => Unread::App { bundle },
                })
            }
        }
    }

    /// A request to the app service, bounded by `APPS_WITHIN`.
    async fn on_apps<T, Fut>(&self, call: impl FnOnce(AppServiceClient<Socket>) -> Fut) -> Result<T>
    where
        Fut: Future<
            Output = (
                AppServiceClient<Socket>,
                std::result::Result<T, IdeviceError>,
            ),
        >,
    {
        let mut adapter = self.tunnel.adapter.clone();
        let dial = async {
            let stream = transport::rsd_stream(&mut adapter, &self.tunnel.rsd, APP_SERVICE).await?;
            AppServiceClient::new(stream).await
        };
        match self.apps.lock().await.ask(APPS_WITHIN, dial, call).await {
            Ok(answer) => Ok(answer),
            Err(Unanswered::Failed(e)) => Err(transport::classify(&self.info.id, &e)),
            Err(Unanswered::Silent) => Err(Error::Transport {
                detail: format!(
                    "{}: the device's app service is not answering, so apps cannot be listed or launched by name; \
                     open an app by tapping its icon on the home screen",
                    self.info.id
                ),
            }),
        }
    }

    fn lost(&self, e: impl std::fmt::Display) -> Error {
        Error::Transport {
            detail: format!("{}: {e}", self.info.id),
        }
    }

    fn display(&self) -> Display {
        self.shown.lock().expect("no panic holds it").display
    }

    /// Reads which way up the device is, unless it was read within `within`. A turn since the last read changes
    /// how frames are shown and where touches go, and the session hears of it as a display change.
    async fn look_at_display(&self, within: Duration) -> Result<Display> {
        {
            let shown = self.shown.lock().expect("no panic holds it");
            if shown.at.elapsed() < within {
                return Ok(shown.display);
            }
        }
        let read = self
            .display_info
            .lock()
            .await
            .read()
            .await
            .map_err(|e| transport::classify(&self.info.id, &e))?;
        let mut shown = self.shown.lock().expect("no panic holds it");
        let now = read.unwrap_or(shown.display);
        let turned = now != shown.display;
        *shown = Shown {
            display: now,
            at: Instant::now(),
        };
        if turned {
            self.turn.store(now.turn, Ordering::Relaxed);
            let _ = self.events.send(DeviceEvent::DisplayChanged {
                screen: now.screen(),
                rotation: now.turn,
            });
        }
        Ok(now)
    }

    async fn rotate(&self, b: Button) -> Result<()> {
        let target = match b {
            Button::Landscape => Orientation::LandscapeLeft,
            _ => Orientation::Portrait,
        };
        let mut adapter = self.tunnel.adapter.clone();
        let dialed =
            transport::rsd_stream(&mut adapter, &self.tunnel.rsd, ORIENTATION_SERVICE).await;
        let stream = match dialed {
            Err(IdeviceError::ServiceNotFound) => {
                return Err(Error::Unsupported {
                    op: Op::Button,
                    reason: "this device lists no service that turns its screen",
                });
            }
            other => other.map_err(|e| self.lost(e))?,
        };
        let mut xpc = RemoteXpcClient::new(stream)
            .await
            .map_err(|e| self.lost(e))?;
        xpc.do_handshake().await.map_err(|e| self.lost(e))?;
        let mut control = OrientationServiceClient::new(xpc);
        for quarter in quarters(&target) {
            let now = control.rotate(quarter).await.map_err(|e| self.lost(e))?;
            if now.locked {
                return Err(Error::Refused {
                    detail: "the device's rotation lock is on, so its screen stays as it is".into(),
                });
            }
            if lies(&now, &target) {
                self.look_at_display(Duration::ZERO).await?;
                return Ok(());
            }
        }
        Err(self.lost("four quarter turns never brought the screen there"))
    }

    /// Presses the usages one report at a time, in order, and releases them in reverse: a modifier sent in the
    /// same report as its key was ignored (the pasted text arrived as a plain "V", Shift+A as "a"; iPad, iOS 27.0).
    async fn press_usages(&self, usages: &[u16]) -> Result<()> {
        let mut keyboard = self.keyboard.lock().await;
        let mut hid = self.hid.lock().await;
        let surface = match &keyboard.service {
            Some((_, surface)) => *surface,
            None => {
                let before = hid
                    .list_connected_services()
                    .await
                    .map_err(|e| self.lost(e))?;
                let service = hid.create_main_keyboard().await.map_err(|e| self.lost(e))?;
                let after = hid
                    .list_connected_services()
                    .await
                    .map_err(|e| self.lost(e))?;
                let Some(surface) = new_keyboard(&before, &after) else {
                    return Err(self.lost("the device lists no new keyboard surface"));
                };
                keyboard.service = Some((service, surface));
                tokio::time::sleep(keyboard.attach_wait()).await;
                surface
            }
        };
        for held in (1..=usages.len()).chain((0..usages.len()).rev()) {
            hid.send_report(surface, hid::keyboard_report(&usages[..held], self.stamp()))
                .await
                .map_err(|e| self.lost(e))?;
            tokio::time::sleep(KEY_STEP).await;
        }
        Ok(())
    }

    /// The time a HID report is stamped with.
    fn stamp(&self) -> u64 {
        hid::ticks(self.started.elapsed())
    }
}

/// The turns that bring the screen to `target` from any of the four ways it can lie: the service only turns a
/// quarter one way or the other and has no call that reads without turning. A left turn takes portrait to landscape
/// left (iPhone 13 Pro Max, iOS 27.0.1).
fn quarters(target: &Orientation) -> [RotationDirection; 4] {
    use RotationDirection::{Left, Right};
    match target {
        Orientation::Portrait => [Right, Left, Left, Left],
        _ => [Left, Right, Right, Right],
    }
}

/// A device lying flat answers that it is face up or down, so the orientation without those two is compared.
fn lies(now: &OrientationState, target: &Orientation) -> bool {
    now.non_flat_orientation == *target
}

/// The keyboard surface among `after` that was not among `before`: the one just made. idevice keeps the id of the
/// keyboard it makes to itself, and its reports are stamped in nanoseconds, so ours name the surface themselves.
fn new_keyboard(before: &[HidSurface], after: &[HidSurface]) -> Option<u64> {
    after
        .iter()
        .find(|s| !before.iter().any(|b| b.service_id == s.service_id))
        .filter(|s| (s.primary_usage_page, s.primary_usage) == (Some(1), Some(6)))
        .map(|s| s.service_id)
}

enum Feedback {
    Keyframe,
    FrameDecoded(u32),
}

/// The stream is the panel's picture, the same however the device is held, so each frame is marked with the turns
/// that make it upright now. Its frame can be larger than the panel, padded black on the right and bottom: 1136 by
/// 2464 for a 1125 by 2436 panel on an iPhone 13 Pro Max with Display Zoom on (2026-11-29).
fn decode(
    queue: mpsc::Receiver<Vec<u8>>,
    store: &FrameStore,
    panel: (u32, u32),
    turn: &AtomicU8,
    feedback: &mpsc::UnboundedSender<Feedback>,
) {
    decode_stream(
        queue,
        |frame| {
            store.publish(
                frame
                    .cropped(panel.0, panel.1)
                    .turned(turn.load(Ordering::Relaxed)),
            );
        },
        |signal| match signal {
            Signal::Keyframe => {
                let _ = feedback.send(Feedback::Keyframe);
            }
            Signal::Decoded(timestamp) => {
                let _ = feedback.send(Feedback::FrameDecoded(timestamp));
            }
            Signal::PublishSkipped { .. } => {}
            Signal::DecodeFailed => {
                store.record_decode_error();
                let _ = feedback.send(Feedback::Keyframe);
            }
        },
        Pacing::default(),
    );
}

/// The receiver reports the device's encoder expects: a liveness report each second, and, as Apple's Device Hub
/// sends them, an acknowledgment per decoded frame and a receiver-control report about every 50 ms. Without the
/// acknowledgments the encoder's long-term references drift away from ours: the status bar updated while the app
/// area stayed on the screen of the first frame (observed on the iPad, 2026-11-06).
async fn rtcp(
    socket: Arc<UdpSocketHandle>,
    device_port: u16,
    our_ssrc: u32,
    media_ssrc: Arc<AtomicU32>,
    highest_seq: Arc<AtomicU32>,
    mut wanted: mpsc::UnboundedReceiver<Feedback>,
) {
    let mut liveness = tokio::time::interval(RTCP_INTERVAL);
    let mut control = tokio::time::interval(RCTL_INTERVAL);
    let started = Instant::now();
    let (mut fir_seq, mut frames, mut base_seq) = (0u8, 0u16, None);
    loop {
        let packet = tokio::select! {
            _ = liveness.tick() => {
                let block = ReportBlock {
                    source_ssrc: media_ssrc.load(Ordering::Relaxed),
                    fraction_lost: 0,
                    cumulative_lost: 0,
                    highest_seq: highest_seq.load(Ordering::Relaxed),
                    jitter: 0,
                    lsr: 0,
                    dlsr: 0,
                };
                build_liveness(our_ssrc, "phonedriver", &[block])
            }
            _ = control.tick() => {
                let highest = highest_seq.load(Ordering::Relaxed) as u16;
                let base = *base_seq.get_or_insert(highest);
                build_rctl(our_ssrc, started.elapsed().as_millis() as u16, frames, highest.wrapping_sub(base))
            }
            Some(feedback) = wanted.recv() => match feedback {
                Feedback::Keyframe => {
                    fir_seq = fir_seq.wrapping_add(1);
                    build_keyframe_request(our_ssrc, "phonedriver", media_ssrc.load(Ordering::Relaxed), &[], fir_seq)
                }
                Feedback::FrameDecoded(timestamp) => {
                    frames = frames.wrapping_add(1);
                    build_frame_ack(our_ssrc, timestamp)
                }
            },
        };
        if socket.send_to(device_port, packet).await.is_err() {
            return;
        }
    }
}

impl Drop for CoreDevice {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

#[async_trait]
impl Device for CoreDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn notice(&self) -> Option<&'static str> {
        self.notice
    }

    async fn push(&self, _app: &AppId, _payload: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: crate::simulator::PHYSICAL_PUSH,
        })
    }

    async fn demo(
        &self,
        _step: &phonedriver_core::demo::DemoStep,
    ) -> Result<Vec<phonedriver_core::demo::Before>> {
        Err(Error::Unsupported {
            op: Op::Demo,
            reason: crate::device::IPHONE_STATUS_BAR,
        })
    }

    /// The elements the accessibility service lists (decision D143). When it does not answer, as DIYgod/pinky saw
    /// on an iPad in every session of one day and on an iPhone for minutes at a time, the tree is one window and no
    /// nodes, and the session reads the screen with OCR as it did before.
    async fn tree(&self) -> Result<RawTree> {
        let screen = self.look_at_display(Duration::ZERO).await?.screen();
        let unread = match self.read_elements(screen).await {
            Ok(reply) => match map::raw_tree(&reply, screen) {
                Ok(tree) => return Ok(tree),
                Err(_) => None,
            },
            Err(unread) => Some(unread),
        };
        let package = match &unread {
            Some(Unread::App { bundle } | Unread::Stalled { bundle }) => bundle.clone(),
            _ => None,
        };
        Ok(RawTree {
            unread: unread.map(|u| match u {
                Unread::App { .. } => phonedriver_core::raw::Unread::App,
                Unread::Stalled { .. } => phonedriver_core::raw::Unread::Stalled,
                Unread::Service => phonedriver_core::raw::Unread::Service,
            }),
            windows: vec![RawWindow {
                title: None,
                id: 0,
                kind: "application".into(),
                package,
                layer: 0,
                bounds: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: screen.w,
                    h: screen.h,
                },
            }],
            ..RawTree::default()
        })
    }

    fn current_screen(&self) -> Option<Size> {
        Some(self.display().screen())
    }

    fn frames(&self) -> Option<watch::Receiver<FrameRef>> {
        Some(self.store.subscribe())
    }

    fn motion(&self) -> Option<Arc<phonedriver_core::motion::Tracker>> {
        Some(self.store.motion())
    }

    async fn screenshot(&self, _q: Quality) -> Result<Image> {
        if *self.ended.borrow() {
            return Err(Error::DeviceGone {
                id: self.info.id.clone(),
            });
        }
        let frame = self.store.latest().ok_or_else(|| Error::Transport {
            detail: "no video frame".into(),
        })?;
        let scale = 1.0 / self.display().scale;
        let (shown_w, shown_h) = frame.display_size();
        let (width, height) = scaled_size(shown_w, shown_h, scale);
        let bytes = tokio::task::spawn_blocking(move || encode_png(&frame, scale))
            .await
            .map_err(|e| self.lost(e))?
            .map_err(|e| self.lost(e))?;
        Ok(Image {
            width,
            height,
            format: ImageFormat::Png,
            bytes,
        })
    }

    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        self.events.subscribe()
    }

    async fn gesture(&self, g: Gesture) -> Result<()> {
        let display = self.look_at_display(DISPLAY_FRESH).await?;
        let steps = touch::schedule(&g, &display);
        let start = Instant::now();
        let mut hid = self.hid.lock().await;
        for step in steps {
            tokio::time::sleep_until(start + Duration::from_millis(u64::from(step.at_ms))).await;
            hid.send_multitouch(&step.contacts, Some(self.stamp()))
                .await
                .map_err(|e| transport::classify(&self.info.id, &e))?;
        }
        Ok(())
    }

    async fn key(&self, k: Key) -> Result<()> {
        let pressed = self.press_usages(&[touch::key_usage(k)]).await;
        self.put_keyboard_away().await;
        pressed
    }

    async fn button(&self, b: Button) -> Result<()> {
        if matches!(b, Button::Landscape | Button::Portrait) {
            return self.rotate(b).await;
        }
        let code = button_usage(b)?;
        if matches!(b, Button::Home | Button::Lock) {
            self.reader.lock().await.mark_leaving(None, false);
        }
        let mut indigo = self.indigo.lock().await;
        let lost = |e| transport::classify(&self.info.id, &e);
        indigo
            .send_button(HID_USAGE_PAGE_CONSUMER, code, ButtonState::Down)
            .await
            .map_err(lost)?;
        tokio::time::sleep(KEY_HOLD).await;
        indigo
            .send_button(HID_USAGE_PAGE_CONSUMER, code, ButtonState::Up)
            .await
            .map_err(lost)
    }

    async fn back(&self) -> Result<Option<&'static str>> {
        let tree = self.tree().await?;
        if tree.nodes.iter().any(|n| n.role == Role::Keyboard) {
            return self.hide_keyboard().await;
        }
        match map::back_button(&tree) {
            Some(at) => {
                self.gesture(phonedriver_core::gesture::tap(at, 1, None))
                    .await?;
                Ok(Some("nav-button"))
            }
            None => {
                self.gesture(map::back_swipe(self.display().screen()))
                    .await?;
                Ok(Some("edge-swipe"))
            }
        }
    }

    async fn hide_keyboard(&self) -> Result<Option<&'static str>> {
        let screen = self.display().screen();
        let Some(plan) = self
            .read_elements(screen)
            .await
            .ok()
            .and_then(|reply| map::hide_keyboard_plan(&reply, screen))
        else {
            return Ok(None);
        };
        let (g, how) = plan.gesture();
        self.gesture(g).await?;
        Ok(Some(how))
    }

    async fn open_url(&self, _url: &Url, _app: Option<&AppId>) -> Result<Option<AppId>> {
        Err(Error::Unsupported {
            op: Op::OpenUrl,
            reason: "the CoreDevice tier cannot open a link yet",
        })
    }

    async fn text(&self, t: TextInput) -> Result<()> {
        match t {
            TextInput::Paste(text) | TextInput::PasteSecret(text) => {
                let mut slot = self.pasteboard.lock().await;
                let held = self.hold(&mut slot).await;
                let before = self.focused_value().await;
                let lost = |e| transport::classify(&self.info.id, &e);
                self.dialed(&mut slot)
                    .await?
                    .set_text(&text)
                    .await
                    .map_err(lost)?;
                let pasted = self.press_usages(&[MOD_GUI, USAGE_V]).await;
                self.put_keyboard_away().await;
                self.until_pasted(before).await;
                if let Some(pasteboard) = slot.as_mut()
                    && pasteboard.put_back(&held).await.is_err()
                {
                    *slot = None;
                }
                pasted
            }
            TextInput::Keystrokes(text) => {
                let mut typed = Ok(());
                for c in text.chars() {
                    let Some((usage, shift)) = touch::char_usage(c) else {
                        typed = Err(Error::Unsupported {
                            op: Op::Text,
                            reason: "keystrokes type US-layout characters only; paste other text",
                        });
                        break;
                    };
                    typed = match shift {
                        true => self.press_usages(&[MOD_SHIFT, usage]).await,
                        false => self.press_usages(&[usage]).await,
                    };
                    if typed.is_err() {
                        break;
                    }
                }
                self.put_keyboard_away().await;
                typed
            }
            TextInput::SetValue(_) | TextInput::SetSecret(_) => Err(Error::Unsupported {
                op: Op::Text,
                reason: "the CoreDevice tier cannot set a field's value; use paste or keys",
            }),
        }
    }

    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>> {
        let mut slot = self.pasteboard.lock().await;
        let lost = |e| transport::classify(&self.info.id, &e);
        for last in [false, true] {
            let pasteboard = self.dialed(&mut slot).await?;
            let done = match &op {
                ClipboardOp::Set(text) => pasteboard.set_text(text).await.map(|()| None),
                ClipboardOp::Get => pasteboard.text().await,
            };
            match done {
                Ok(text) => return Ok(text),
                Err(e) if last => return Err(lost(e)),
                Err(_) => *slot = None,
            }
        }
        Ok(None)
    }

    async fn apps(&self) -> Result<Vec<App>> {
        let listed = self
            .on_apps(|mut apps| async move {
                let answer = list_apps(&mut apps, false).await;
                (apps, answer)
            })
            .await?;
        let mut apps: Vec<App> = listed
            .into_iter()
            .map(|a| App {
                id: AppId(a.bundle_identifier),
                name: a.name,
                system: a.is_first_party,
            })
            .collect();
        apps.sort_by(|a, b| a.id.0.cmp(&b.id.0));
        Ok(apps)
    }

    /// `fresh` ends the app first: an app in front that stopped answering left the accessibility service answering
    /// no app until the app was gone (decision D265).
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<()> {
        self.reader.lock().await.mark_leaving(Some(&app.0), fresh);
        let bundle = app.0.clone();
        let launched = self
            .on_apps(|mut apps| async move {
                let answer = apps
                    .launch_application(bundle, &[], fresh, false, None, None, None)
                    .await;
                (apps, answer)
            })
            .await;
        if launched.is_err() {
            self.reader.lock().await.leaving = None;
        }
        launched.map(|_| ())
    }

    async fn memory_kb(&self, app: &AppId) -> Result<Option<u64>> {
        Ok(self.used(app).await?.map(|u| u.memory_kb))
    }

    async fn perf(&self, app: &AppId, _reset: bool) -> Result<phonedriver_core::perf::Reading> {
        Ok(meters::perf_reading(
            self.used(app).await?,
            meters::NO_FRAMES_DEVICE,
            false,
        ))
    }

    async fn drain(&self, app: &AppId) -> Result<phonedriver_core::drain::Reading> {
        let used = self.used(app).await?;
        Ok(meters::drain_reading(used, meters::up_ms(), false))
    }

    async fn foreground(&self) -> Result<Option<AppId>> {
        let mut reader = self.reader.lock().await;
        let Some(session) = self.session(&mut reader).await else {
            return Ok(None);
        };
        let front = match session.front().await {
            Ok(front) => front,
            Err(_) => {
                reader.fail();
                return Ok(None);
            }
        };
        reader.used = Instant::now();
        self.learn(&mut reader, front.pid).await;
        let bundle = reader.bundles.get(&front.pid).cloned().flatten();
        reader.front = Some((front.pid, bundle.clone()));
        Ok(bundle.map(AppId))
    }
}

/// The device's apps; `every` adds app clips, hidden and internal apps. They are asked for as `devicectl device info
/// apps` asks, in a stream: an iPhone 13 Pro Max on iOS 27.0.1 never answered `listapps` and answered
/// `streamapplist` in about 40 ms (D252).
impl CoreDevice {
    /// What the app's processes hold and have used, through the tunnel the stream is on (decision D720).
    async fn used(&self, app: &AppId) -> Result<Option<Used>> {
        let udid = self.info.id.strip_prefix("ios:").unwrap_or(&self.info.id);
        meters::on_device(self.tunnel.clone(), udid, &app.0).await
    }
}

async fn list_apps<R: ReadWrite>(
    apps: &mut AppServiceClient<R>,
    every: bool,
) -> std::result::Result<Vec<AppListEntry>, IdeviceError> {
    apps.stream_apps(every, true, every, every, true)
        .try_collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turns_reach_portrait_and_landscape_from_every_way_the_device_can_lie() {
        let ways = [
            Orientation::Portrait,
            Orientation::LandscapeLeft,
            Orientation::PortraitUpsideDown,
            Orientation::LandscapeRight,
        ];
        for (target, usual) in [(1, 0), (0, 1)] {
            for start in 0..4 {
                let mut at = start;
                let turns = quarters(&ways[target])
                    .iter()
                    .position(|turn| {
                        at = match turn {
                            RotationDirection::Left => (at + 1) % 4,
                            RotationDirection::Right => (at + 3) % 4,
                        };
                        at == target
                    })
                    .expect("four turns are enough");
                assert!(start != usual || turns == 0, "one turn from the usual way");
            }
        }
    }

    #[test]
    fn a_flat_device_lies_as_its_orientation_without_the_faces() {
        let now = OrientationState {
            orientation: Orientation::FaceUp,
            non_flat_orientation: Orientation::LandscapeLeft,
            locked: false,
        };
        assert!(lies(&now, &Orientation::LandscapeLeft));
        assert!(!lies(&now, &Orientation::Portrait));
    }

    #[test]
    fn the_first_keyboard_of_a_connection_is_given_longer_to_attach() {
        let mut keyboard = Keyboard::default();
        assert_eq!(keyboard.attach_wait(), Duration::from_millis(800));
        assert_eq!(keyboard.attach_wait(), Duration::from_millis(300));
    }

    #[test]
    fn the_keyboard_just_made_is_the_surface_that_was_not_listed_before() {
        let surface = |id, product: &str| HidSurface {
            service_id: id,
            product: Some(product.into()),
            primary_usage: Some(6),
            primary_usage_page: Some(1),
        };
        let before = [
            surface(257, "CoreDevice touchscreen(nil)"),
            surface(512, "CoreDevice keyboard"),
        ];
        let after = [
            before[0].clone(),
            before[1].clone(),
            surface(4_294_975_489, "idevice mainKeyboard"),
        ];
        assert_eq!(new_keyboard(&before, &after), Some(4_294_975_489));
        assert_eq!(new_keyboard(&after, &after), None);
        let two = [after[2].clone(), surface(900, "someone else's keyboard")];
        assert_eq!(new_keyboard(&before, &two), Some(4_294_975_489));
    }

    #[test]
    fn an_action_that_sends_the_app_in_front_away_marks_it_leaving_and_one_that_keeps_it_does_not()
    {
        let after = |front: &str, arriving: Option<&str>, fresh: bool| {
            let mut reader = Reader::new();
            reader.front = Some((400, Some(front.into())));
            reader.mark_leaving(arriving, fresh);
            reader.leaving.map(|(pid, _)| pid)
        };
        let testbed = "dev.phonedriver.testbed";
        assert_eq!(after(testbed, None, false), Some(400), "home and lock");
        assert_eq!(
            after(testbed, Some("com.apple.Preferences"), false),
            Some(400),
            "a launch of another app"
        );
        assert_eq!(
            after(testbed, Some(testbed), true),
            Some(400),
            "launch --restart"
        );
        assert_eq!(
            after(testbed, Some(testbed), false),
            None,
            "a launch of the app in front keeps it there"
        );
        assert_eq!(
            after("com.apple.springboard", None, false),
            None,
            "SpringBoard is never sent to the background"
        );
        let mut reader = Reader::new();
        reader.mark_leaving(None, false);
        assert_eq!(
            reader.leaving, None,
            "no read yet, so no app known in front"
        );
    }

    #[test]
    fn an_app_that_did_not_answer_rests_alone_and_a_second_app_unread_rests_the_service() {
        let mut reader = Reader::new();
        reader.app_failed(7, None);
        reader.app_failed(7, None);
        assert!(reader.app_resting(7));
        assert!(
            !reader.resting(),
            "the next app in front is read at once (Settings after the Testbed, the test iPhone)"
        );
        assert!(!reader.app_resting(8));
        reader.app_answered(8);
        assert!(
            reader.app_resting(7),
            "another app's answer does not end this app's rest"
        );
        reader
            .silent_apps
            .insert(7, (Instant::now() - TREE_RETRY_AFTER, 2));
        assert!(!reader.app_resting(7), "it is tried again after the rest");

        let mut reader = Reader::new();
        reader.app_failed(7, None);
        reader.app_failed(8, None);
        assert!(
            reader.resting(),
            "two apps unread in a row: the service is silent"
        );

        let mut reader = Reader::new();
        assert!(matches!(reader.service_unread(), Unread::Service));
        reader.app_failed(7, Some("dev.phonedriver.testbed".into()));
        reader.fail();
        assert!(
            matches!(reader.service_unread(), Unread::Stalled { bundle: Some(ref b) } if b == "dev.phonedriver.testbed"),
            "the service silent since an app stopped answering names that app"
        );
        reader.app_answered(8);
        assert!(matches!(reader.service_unread(), Unread::Service));
    }

    #[test]
    fn every_button_is_a_usage_or_unsupported_and_back_is_not_pressed_here() {
        use Button::*;
        for b in [
            Home,
            Back,
            Recents,
            Notifications,
            Lock,
            VolumeUp,
            VolumeDown,
            Fingerprint,
            WrongFingerprint,
            Landscape,
            Portrait,
        ] {
            let pressed = button_usage(b);
            assert_eq!(
                pressed.is_ok(),
                matches!(b, Home | Lock | VolumeUp | VolumeDown),
                "{b:?}: {pressed:?}"
            );
        }
    }

    #[test]
    fn a_read_that_failed_once_is_tried_again_soon_and_two_in_a_row_rest_the_service() {
        let mut reader = Reader::new();
        reader.fail();
        assert!(reader.resting());
        reader.failed = Some(Instant::now() - TREE_RETRY_SOON);
        assert!(
            !reader.resting(),
            "one request the device left unanswered while an app left the screen"
        );
        reader.fail();
        assert!(reader.resting());
        reader.failed = Some(Instant::now() - TREE_RETRY_SOON);
        assert!(reader.resting());
        reader.answered();
        assert!(!reader.resting());
    }

    async fn app_service_that_answers_only_the_stream(mut phone: tokio::io::DuplexStream) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let asked = b"com.apple.coredevice.feature.streamapplist";
        let mut heard = Vec::new();
        let mut buf = [0u8; 4096];
        while !heard.windows(asked.len()).any(|w| w == asked) {
            match phone.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => heard.extend_from_slice(&buf[..n]),
            }
        }
        let testbed = plist::Value::Dictionary(plist::Dictionary::from_iter([
            (
                "bundleIdentifier".to_string(),
                plist::Value::from("dev.phonedriver.testbed"),
            ),
            ("name".to_string(), plist::Value::from("Testbed")),
            (
                "path".to_string(),
                plist::Value::from(
                    "/private/var/containers/Bundle/Application/87E2FDC0-D162-4C9B-8071-1DFFC3E37BF1/Testbed.app",
                ),
            ),
            ("bundleVersion".to_string(), plist::Value::from("1")),
            ("version".to_string(), plist::Value::from("1.0")),
            ("isRemovable".to_string(), plist::Value::Boolean(true)),
            ("isFirstParty".to_string(), plist::Value::Boolean(false)),
            ("isDeveloperApp".to_string(), plist::Value::Boolean(true)),
            ("isInternal".to_string(), plist::Value::Boolean(false)),
            ("isHidden".to_string(), plist::Value::Boolean(false)),
            ("isAppClip".to_string(), plist::Value::Boolean(false)),
        ]));
        let status = |status: plist::Value| {
            plist::Value::Dictionary(plist::Dictionary::from_iter([(
                "CoreDevice.XPCMessageKey.sideChannelStatus".to_string(),
                status,
            )]))
        };
        let pushing = status(plist::Value::Dictionary(plist::Dictionary::from_iter([(
            "pushing".to_string(),
            plist::Value::Dictionary(plist::Dictionary::from_iter([(
                "elements".to_string(),
                plist::Value::Array(vec![testbed]),
            )])),
        )])));
        let finished = status(plist::Value::Dictionary(plist::Dictionary::from_iter([(
            "finishStreaming".to_string(),
            plist::Value::Boolean(true),
        )])));
        for (id, reply) in [pushing, finished].into_iter().enumerate() {
            let message = idevice::xpc::XPCMessage {
                flags: 0x101,
                message: Some(reply.into()),
                message_id: Some(id as u64),
            }
            .encode(id as u64)
            .unwrap();
            let mut frame = (message.len() as u32).to_be_bytes()[1..].to_vec();
            frame.extend_from_slice(&[0, 0, 0, 0, 0, 1]);
            frame.extend_from_slice(&message);
            phone.write_all(&frame).await.unwrap();
        }
        let _ = phone.read(&mut buf).await;
    }

    #[tokio::test]
    async fn apps_are_asked_for_in_the_stream_that_an_iphone_on_ios_27_answers() {
        let (ours, phone) = tokio::io::duplex(1 << 16);
        tokio::spawn(app_service_that_answers_only_the_stream(phone));
        let mut apps = AppServiceClient::new(ours).await.unwrap();
        let listed = tokio::time::timeout(Duration::from_secs(2), list_apps(&mut apps, false))
            .await
            .expect("this app service answers `streamapplist` only, as an iPhone 13 Pro Max on iOS 27.0.1 did")
            .unwrap();
        let listed: Vec<(&str, &str)> = listed
            .iter()
            .map(|a| (a.bundle_identifier.as_str(), a.name.as_str()))
            .collect();
        assert_eq!(listed, [("dev.phonedriver.testbed", "Testbed")]);
    }

    async fn answers(n: u32) -> (u32, std::result::Result<u32, &'static str>) {
        (n, Ok(n))
    }

    async fn never(n: u32) -> (u32, std::result::Result<u32, &'static str>) {
        std::future::pending::<()>().await;
        (n, Ok(n))
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_goes_silent_is_given_up_on_and_left_alone_for_a_while() {
        let dials = std::cell::Cell::new(0);
        let dial = || async {
            dials.set(dials.get() + 1);
            Ok::<u32, &str>(dials.get())
        };
        let mut apps = Quiet::new();
        let within = Duration::from_secs(5);
        assert_eq!(apps.ask(within, dial(), answers).await, Ok(1));
        assert_eq!(
            apps.ask(within, dial(), answers).await,
            Ok(1),
            "a connection that answered is kept"
        );

        let started = Instant::now();
        let asked =
            tokio::time::timeout(Duration::from_secs(60), apps.ask(within, dial(), never)).await;
        assert_eq!(
            asked,
            Ok(Err(Unanswered::Silent)),
            "a request that is never answered is given up on"
        );
        assert_eq!(started.elapsed(), within);

        let started = Instant::now();
        assert_eq!(
            apps.ask(within, dial(), answers).await,
            Err(Unanswered::Silent)
        );
        assert_eq!(
            started.elapsed(),
            Duration::ZERO,
            "a silent service is not asked again at once"
        );
        assert_eq!(dials.get(), 1);

        tokio::time::advance(APPS_RETRY_AFTER).await;
        assert_eq!(
            apps.ask(within, dial(), answers).await,
            Ok(2),
            "later it is asked again, on a new connection, since the late answer would be read as the next one's"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_silent_each_time_it_is_asked_is_left_alone_twice_as_long_each_time() {
        let mut apps = Quiet::new();
        let within = Duration::from_secs(5);
        let tried = std::cell::Cell::new(0);
        let hangs = |n: u32| {
            tried.set(tried.get() + 1);
            never(n)
        };
        let mut asked_at = Vec::new();
        while asked_at.len() < 7 {
            let before = tried.get();
            let answer = apps.ask(within, async { Ok(1) }, &hangs).await;
            assert_eq!(answer, Err(Unanswered::Silent));
            if tried.get() > before {
                asked_at.push(Instant::now());
            } else {
                tokio::time::advance(Duration::from_secs(1)).await;
            }
        }
        let left_alone: Vec<u64> = asked_at
            .windows(2)
            .map(|w| (w[1] - w[0] - within).as_secs())
            .collect();
        assert_eq!(left_alone, [30, 60, 120, 240, 480, 480]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_fails_drops_its_connection_and_the_next_dials_again() {
        let dials = std::cell::Cell::new(0);
        let dial = || async {
            dials.set(dials.get() + 1);
            Ok::<u32, &str>(dials.get())
        };
        let fails = |n: u32| async move { (n, Err::<u32, _>("closed")) };
        let mut apps = Quiet::new();
        let within = Duration::from_secs(5);
        assert_eq!(
            apps.ask(within, dial(), fails).await,
            Err(Unanswered::Failed("closed"))
        );
        assert_eq!(apps.ask(within, dial(), answers).await, Ok(2));
    }
}
