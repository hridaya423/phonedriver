//! The part of the Java Debug Wire Protocol that Compose's source lines need (decision D497): look classes up, stop
//! the app's main thread at a breakpoint, and call methods on that thread. A debuggable app serves it through adb's
//! `jdwp:<pid>` service, so no port opens on this machine, and the app lets go of every thread when the connection
//! ends, however it ends.

use std::collections::VecDeque;
use std::time::Duration;

use phonedriver_core::error::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub type Result<T> = std::result::Result<T, Error>;

const HANDSHAKE: &[u8] = b"JDWP-Handshake";
const FLAG_REPLY: u8 = 0x80;
const EVENT_SET: u8 = 64;
const EVENT_COMPOSITE: u8 = 100;
const BREAKPOINT: u8 = 2;
const SUSPEND_EVENT_THREAD: u8 = 1;
const MOD_LOCATION_ONLY: u8 = 7;
const INVOKE_SINGLE_THREADED: i32 = 1;
const TAG_OBJECT: u8 = b'L';
const TAG_STRING: u8 = b's';
const TYPE_CLASS: u8 = 1;
const PACKET_LIMIT: usize = 32 << 20;
const WRITE_CHUNK: usize = 16 << 10;
const ANSWER_LIMIT: Duration = Duration::from_secs(10);

fn transport(detail: impl Into<String>) -> Error {
    Error::Transport {
        detail: detail.into(),
    }
}

fn error_name(code: u16) -> &'static str {
    match code {
        10 => "invalid thread",
        13 => "thread not suspended",
        20 => "invalid object",
        21 => "invalid class",
        22 => "class not prepared",
        23 => "invalid method",
        24 => "invalid location",
        30 => "invalid slot",
        99 => "not implemented",
        502 => "already invoking",
        _ => "error",
    }
}

#[derive(Debug, Clone, Copy)]
struct Sizes {
    method: usize,
    object: usize,
    ref_type: usize,
}

/// An argument for a call made in the app.
#[derive(Debug, Clone, Copy)]
pub enum Arg {
    Object(u64),
    Str(u64),
}

/// What a call in the app returned: the value's tag and its object id (or number).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ret {
    pub tag: u8,
    pub value: u64,
}

pub struct Jdwp<S> {
    s: S,
    next: u32,
    sizes: Sizes,
    events: VecDeque<(u16, Vec<u8>)>,
    limit: Duration,
    last: (u8, u8),
}

fn id(v: u64, width: usize) -> Vec<u8> {
    v.to_be_bytes()[8 - width..].to_vec()
}

fn text(s: &str) -> Vec<u8> {
    let mut v = (s.len() as u32).to_be_bytes().to_vec();
    v.extend_from_slice(s.as_bytes());
    v
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let out = self
            .b
            .get(self.at..self.at + n)
            .ok_or_else(|| transport("the app's debugger answer was cut short"))?;
        self.at += n;
        Ok(out)
    }

    fn uint(&mut self, width: usize) -> Result<u64> {
        Ok(self
            .take(width)?
            .iter()
            .fold(0, |a, &b| a << 8 | u64::from(b)))
    }

    fn string(&mut self) -> Result<String> {
        let n = self.uint(4)? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Jdwp<S> {
    /// Shakes hands and asks how wide the app's ids are. A debugger already attached makes the app close the
    /// connection before it answers, which is what the error says.
    pub async fn connect(mut s: S) -> Result<Self> {
        let attached = || {
            transport(
                "the app did not answer the debugger handshake: another debugger (Android Studio?) is probably attached to it, or it is not a debuggable build",
            )
        };
        s.write_all(HANDSHAKE).await.map_err(|_| attached())?;
        let mut hello = [0u8; HANDSHAKE.len()];
        s.read_exact(&mut hello).await.map_err(|_| attached())?;
        if hello != HANDSHAKE {
            return Err(attached());
        }
        let mut j = Jdwp {
            s,
            next: 0,
            sizes: Sizes {
                method: 8,
                object: 8,
                ref_type: 8,
            },
            events: VecDeque::new(),
            limit: ANSWER_LIMIT,
            last: (0, 0),
        };
        let body = j.command(1, 7, Vec::new()).await?;
        let mut r = Reader { b: &body, at: 0 };
        let _field = r.uint(4)?;
        j.sizes.method = r.uint(4)? as usize;
        j.sizes.object = r.uint(4)? as usize;
        j.sizes.ref_type = r.uint(4)? as usize;
        if [j.sizes.method, j.sizes.object, j.sizes.ref_type]
            .iter()
            .any(|w| !(1..=8).contains(w))
        {
            return Err(transport(
                "the app's debugger uses id sizes phonedriver cannot read",
            ));
        }
        Ok(j)
    }

    async fn read_packet(&mut self) -> Result<(u8, u32, u16, Vec<u8>)> {
        let io = |e: std::io::Error| transport(format!("the app's debugger connection ended: {e}"));
        let mut head = [0u8; 11];
        self.s.read_exact(&mut head).await.map_err(io)?;
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if !(11..=PACKET_LIMIT).contains(&len) {
            return Err(transport(
                "the app's debugger sent a packet that is not JDWP",
            ));
        }
        let mut body = vec![0u8; len - 11];
        self.s.read_exact(&mut body).await.map_err(io)?;
        let reply_id = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
        let code = u16::from_be_bytes([head[9], head[10]]);
        Ok((head[8], reply_id, code, body))
    }

    async fn command(&mut self, set: u8, cmd: u8, data: Vec<u8>) -> Result<Vec<u8>> {
        let limit = self.limit;
        tokio::time::timeout(limit, self.exchange(set, cmd, data))
            .await
            .unwrap_or_else(|_| {
                Err(transport(format!(
                    "the app did not answer a debugger command within {} s",
                    limit.as_secs_f32()
                )))
            })
    }

    async fn exchange(&mut self, set: u8, cmd: u8, data: Vec<u8>) -> Result<Vec<u8>> {
        self.next += 1;
        self.last = (set, cmd);
        let want = self.next;
        let mut packet = ((11 + data.len()) as u32).to_be_bytes().to_vec();
        packet.extend_from_slice(&want.to_be_bytes());
        packet.extend_from_slice(&[0, set, cmd]);
        packet.extend_from_slice(&data);
        self.s
            .write_all(&packet)
            .await
            .map_err(|e| transport(format!("the app's debugger connection ended: {e}")))?;
        loop {
            let (flags, got, code, body) = self.read_packet().await?;
            if flags & FLAG_REPLY == 0 {
                self.events.push_back((code, body));
                continue;
            }
            if got != want {
                continue;
            }
            if code != 0 {
                return Err(Error::Refused {
                    detail: format!(
                        "the app's debugger refused command {set}/{cmd}: {} ({code})",
                        error_name(code)
                    ),
                });
            }
            return Ok(body);
        }
    }

    /// The command set and number of the last command sent, for saying which one an app stopped answering.
    pub fn last_command(&self) -> (u8, u8) {
        self.last
    }

    /// Tells the app this debugger is done, so it drops every request and lets go of every thread and takes the
    /// next debugger at once. Without it the app held on to a debugger whose connection had closed, and the next
    /// read was refused as if one were attached.
    pub async fn dispose(&mut self) -> Result<()> {
        self.command(1, 6, Vec::new()).await.map(|_| ())
    }

    /// The id of the class with this signature (`Landroid/app/ActivityThread;`), when the app has loaded it.
    pub async fn class(&mut self, signature: &str) -> Result<Option<u64>> {
        let body = self.command(1, 2, text(signature)).await?;
        let mut r = Reader { b: &body, at: 0 };
        if r.uint(4)? == 0 {
            return Ok(None);
        }
        let _kind = r.uint(1)?;
        Ok(Some(r.uint(self.sizes.ref_type)?))
    }

    /// The id of the method with this name and signature, declared by the class itself.
    pub async fn method(&mut self, class: u64, name: &str, signature: Option<&str>) -> Result<u64> {
        let body = self.command(2, 5, id(class, self.sizes.ref_type)).await?;
        let mut r = Reader { b: &body, at: 0 };
        for _ in 0..r.uint(4)? {
            let method = r.uint(self.sizes.method)?;
            let (n, s) = (r.string()?, r.string()?);
            r.take(4)?;
            if n == name && signature.is_none_or(|want| want == s) {
                return Ok(method);
            }
        }
        Err(Error::Refused {
            detail: format!("the app's class has no method {name}"),
        })
    }

    /// Stops the thread that reaches the start of the method, and only that thread.
    pub async fn break_at(&mut self, class: u64, method: u64) -> Result<u32> {
        let mut data = vec![BREAKPOINT, SUSPEND_EVENT_THREAD];
        data.extend_from_slice(&1i32.to_be_bytes());
        data.push(MOD_LOCATION_ONLY);
        data.push(TYPE_CLASS);
        data.extend(id(class, self.sizes.ref_type));
        data.extend(id(method, self.sizes.method));
        data.extend_from_slice(&0u64.to_be_bytes());
        let body = self.command(15, 1, data).await?;
        Ok(Reader { b: &body, at: 0 }.uint(4)? as u32)
    }

    pub async fn clear_break(&mut self, request: u32) -> Result<()> {
        let mut data = vec![BREAKPOINT];
        data.extend_from_slice(&request.to_be_bytes());
        self.command(15, 2, data).await.map(|_| ())
    }

    /// Waits for the breakpoint `request` and gives the thread it stopped.
    pub async fn stopped(&mut self, request: u32) -> Result<u64> {
        loop {
            while let Some((command, event)) = self.events.pop_front() {
                if command == u16::from(EVENT_SET) << 8 | u16::from(EVENT_COMPOSITE)
                    && let Some(thread) = self.breakpoint_thread(&event, request)?
                {
                    return Ok(thread);
                }
            }
            let (flags, _, code, body) = self.read_packet().await?;
            if flags & FLAG_REPLY == 0 {
                self.events.push_back((code, body));
            }
        }
    }

    fn breakpoint_thread(&self, event: &[u8], request: u32) -> Result<Option<u64>> {
        let mut r = Reader { b: event, at: 0 };
        let _policy = r.uint(1)?;
        for _ in 0..r.uint(4)? {
            let kind = r.uint(1)? as u8;
            let req = r.uint(4)? as u32;
            if kind != BREAKPOINT {
                return Ok(None);
            }
            let thread = r.uint(self.sizes.object)?;
            if req == request {
                return Ok(Some(thread));
            }
            r.take(1 + self.sizes.ref_type + self.sizes.method + 8)?;
        }
        Ok(None)
    }

    pub async fn resume(&mut self, thread: u64) -> Result<()> {
        self.command(11, 3, id(thread, self.sizes.object))
            .await
            .map(|_| ())
    }

    pub async fn instances(&mut self, class: u64) -> Result<Vec<u64>> {
        let mut data = id(class, self.sizes.ref_type);
        data.extend_from_slice(&0i32.to_be_bytes());
        let body = self.command(2, 16, data).await?;
        let mut r = Reader { b: &body, at: 0 };
        let n = r.uint(4)?;
        let mut out = Vec::new();
        for _ in 0..n {
            r.take(1)?;
            out.push(r.uint(self.sizes.object)?);
        }
        Ok(out)
    }

    pub async fn class_loader(&mut self, class: u64) -> Result<u64> {
        let body = self.command(2, 2, id(class, self.sizes.ref_type)).await?;
        Reader { b: &body, at: 0 }.uint(self.sizes.object)
    }

    pub async fn string(&mut self, s: &str) -> Result<u64> {
        let body = self.command(1, 11, text(s)).await?;
        Reader { b: &body, at: 0 }.uint(self.sizes.object)
    }

    pub async fn string_value(&mut self, object: u64) -> Result<String> {
        let body = self.command(10, 1, id(object, self.sizes.object)).await?;
        Reader { b: &body, at: 0 }.string()
    }

    /// A byte array in the app holding `bytes`.
    pub async fn bytes(&mut self, array_class: u64, bytes: &[u8]) -> Result<u64> {
        let mut data = id(array_class, self.sizes.ref_type);
        data.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
        let body = self.command(4, 1, data).await?;
        let mut r = Reader { b: &body, at: 0 };
        r.take(1)?;
        let array = r.uint(self.sizes.object)?;
        for (n, chunk) in bytes.chunks(WRITE_CHUNK).enumerate() {
            let mut data = id(array, self.sizes.object);
            data.extend_from_slice(&((n * WRITE_CHUNK) as i32).to_be_bytes());
            data.extend_from_slice(&(chunk.len() as i32).to_be_bytes());
            data.extend_from_slice(chunk);
            self.command(13, 3, data).await?;
        }
        Ok(array)
    }

    fn args(&self, args: &[Arg]) -> Vec<u8> {
        let mut data = (args.len() as i32).to_be_bytes().to_vec();
        for a in args {
            let (tag, v) = match a {
                Arg::Object(v) => (TAG_OBJECT, v),
                Arg::Str(v) => (TAG_STRING, v),
            };
            data.push(tag);
            data.extend(id(*v, self.sizes.object));
        }
        data
    }

    fn returned(&self, body: &[u8]) -> Result<Ret> {
        let mut r = Reader { b: body, at: 0 };
        let tag = r.uint(1)? as u8;
        let width = match tag {
            b'B' | b'Z' => 1,
            b'C' | b'S' => 2,
            b'F' | b'I' => 4,
            b'J' | b'D' => 8,
            b'V' => 0,
            _ => self.sizes.object,
        };
        let value = r.uint(width)?;
        r.take(1)?;
        if r.uint(self.sizes.object)? != 0 {
            return Err(Error::Refused {
                detail: "the call made in the app threw an exception".into(),
            });
        }
        Ok(Ret { tag, value })
    }

    /// Calls a static method on `thread`, which a breakpoint stopped.
    pub async fn invoke_static(
        &mut self,
        class: u64,
        thread: u64,
        method: u64,
        args: &[Arg],
    ) -> Result<Ret> {
        let mut data = id(class, self.sizes.ref_type);
        data.extend(id(thread, self.sizes.object));
        data.extend(id(method, self.sizes.method));
        data.extend(self.args(args));
        data.extend_from_slice(&INVOKE_SINGLE_THREADED.to_be_bytes());
        let body = self.command(3, 3, data).await?;
        self.returned(&body)
    }

    /// Makes a new object of `class` with the constructor `method`.
    pub async fn new_instance(
        &mut self,
        class: u64,
        thread: u64,
        method: u64,
        args: &[Arg],
    ) -> Result<u64> {
        let mut data = id(class, self.sizes.ref_type);
        data.extend(id(thread, self.sizes.object));
        data.extend(id(method, self.sizes.method));
        data.extend(self.args(args));
        data.extend_from_slice(&INVOKE_SINGLE_THREADED.to_be_bytes());
        let body = self.command(3, 4, data).await?;
        let mut r = Reader { b: &body, at: 0 };
        r.take(1)?;
        let object = r.uint(self.sizes.object)?;
        r.take(1)?;
        if object == 0 || r.uint(self.sizes.object)? != 0 {
            return Err(Error::Refused {
                detail: "the constructor called in the app threw an exception".into(),
            });
        }
        Ok(object)
    }

    /// Calls an instance method of `object`, declared by `class`.
    pub async fn invoke(
        &mut self,
        object: u64,
        thread: u64,
        class: u64,
        method: u64,
        args: &[Arg],
    ) -> Result<Ret> {
        let mut data = id(object, self.sizes.object);
        data.extend(id(thread, self.sizes.object));
        data.extend(id(class, self.sizes.ref_type));
        data.extend(id(method, self.sizes.method));
        data.extend(self.args(args));
        data.extend_from_slice(&INVOKE_SINGLE_THREADED.to_be_bytes());
        let body = self.command(9, 6, data).await?;
        self.returned(&body)
    }

    /// The class a `java.lang.Class` object stands for.
    pub async fn reflected(&mut self, class_object: u64) -> Result<u64> {
        let body = self
            .command(17, 1, id(class_object, self.sizes.object))
            .await?;
        let mut r = Reader { b: &body, at: 0 };
        r.take(1)?;
        r.uint(self.sizes.ref_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::DuplexStream;

    enum Step {
        Reply(u8, u8, Vec<u8>),
        Event(Vec<u8>),
        Fail(u8, u8, u16),
    }

    fn sizes_reply() -> Vec<u8> {
        [8u32; 5].iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    async fn serve(mut s: DuplexStream, steps: Vec<Step>) {
        let mut hello = [0u8; 14];
        s.read_exact(&mut hello).await.unwrap();
        s.write_all(&hello).await.unwrap();
        let mut last = 0u32;
        for step in steps {
            if let Step::Event(body) = &step {
                let mut p = ((11 + body.len()) as u32).to_be_bytes().to_vec();
                p.extend_from_slice(&[0, 0, 0, 0, 0, 64, 100]);
                p.extend_from_slice(body);
                s.write_all(&p).await.unwrap();
                continue;
            }
            let mut head = [0u8; 11];
            s.read_exact(&mut head).await.unwrap();
            let len = u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
            let mut body = vec![0u8; len - 11];
            s.read_exact(&mut body).await.unwrap();
            last = u32::from_be_bytes(head[4..8].try_into().unwrap());
            let (set, cmd, code, reply) = match step {
                Step::Reply(a, b, r) => (a, b, 0, r),
                Step::Fail(a, b, c) => (a, b, c, Vec::new()),
                Step::Event(_) => unreachable!(),
            };
            assert_eq!((head[9], head[10]), (set, cmd), "the command sent");
            let mut p = ((11 + reply.len()) as u32).to_be_bytes().to_vec();
            p.extend_from_slice(&last.to_be_bytes());
            p.push(0x80);
            p.extend_from_slice(&code.to_be_bytes());
            p.extend_from_slice(&reply);
            s.write_all(&p).await.unwrap();
        }
        let _ = last;
    }

    fn class_reply(id: u64) -> Vec<u8> {
        let mut v = 1u32.to_be_bytes().to_vec();
        v.push(1);
        v.extend_from_slice(&id.to_be_bytes());
        v.extend_from_slice(&7u32.to_be_bytes());
        v
    }

    async fn connected(steps: Vec<Step>) -> Jdwp<DuplexStream> {
        let (a, b) = tokio::io::duplex(1 << 16);
        tokio::spawn(serve(b, steps));
        Jdwp::connect(a).await.unwrap()
    }

    #[tokio::test]
    async fn a_class_and_a_method_are_found_by_signature_and_name() {
        let mut methods = 2u32.to_be_bytes().to_vec();
        for (id, name, sig) in [
            (0x10u64, "other", "()V"),
            (0x11, "wrap", "([B)Ljava/nio/ByteBuffer;"),
        ] {
            methods.extend_from_slice(&id.to_be_bytes());
            for t in [name, sig] {
                methods.extend_from_slice(&(t.len() as u32).to_be_bytes());
                methods.extend_from_slice(t.as_bytes());
            }
            methods.extend_from_slice(&1u32.to_be_bytes());
        }
        let mut j = connected(vec![
            Step::Reply(1, 7, sizes_reply()),
            Step::Reply(1, 2, class_reply(0x99)),
            Step::Reply(2, 5, methods),
        ])
        .await;
        let class = j.class("Ljava/nio/ByteBuffer;").await.unwrap().unwrap();
        assert_eq!(class, 0x99);
        assert_eq!(
            j.method(class, "wrap", Some("([B)Ljava/nio/ByteBuffer;"))
                .await
                .unwrap(),
            0x11
        );
    }

    #[tokio::test]
    async fn a_breakpoint_names_the_thread_it_stopped_and_other_requests_are_passed_over() {
        let event = |request: u32, thread: u64| {
            let mut b = vec![1];
            b.extend_from_slice(&1i32.to_be_bytes());
            b.push(2);
            b.extend_from_slice(&request.to_be_bytes());
            b.extend_from_slice(&thread.to_be_bytes());
            b.push(1);
            b.extend_from_slice(&[0u8; 24]);
            b
        };
        let mut j = connected(vec![
            Step::Reply(1, 7, sizes_reply()),
            Step::Reply(15, 1, 5u32.to_be_bytes().to_vec()),
            Step::Event(event(9, 0x70)),
            Step::Event(event(5, 0x55)),
        ])
        .await;
        let request = j.break_at(1, 2).await.unwrap();
        assert_eq!(request, 5);
        assert_eq!(j.stopped(request).await.unwrap(), 0x55);
    }

    #[tokio::test]
    async fn a_call_that_throws_in_the_app_and_a_refused_command_are_errors_that_say_so() {
        let mut thrown = vec![b'L'];
        thrown.extend_from_slice(&0u64.to_be_bytes());
        thrown.push(b'L');
        thrown.extend_from_slice(&0x42u64.to_be_bytes());
        let mut j = connected(vec![
            Step::Reply(1, 7, sizes_reply()),
            Step::Reply(3, 3, thrown),
            Step::Fail(3, 3, 13),
        ])
        .await;
        let e = j.invoke_static(1, 2, 3, &[]).await.unwrap_err();
        assert!(e.to_string().contains("threw an exception"), "{e}");
        let e = j.invoke_static(1, 2, 3, &[]).await.unwrap_err();
        assert!(e.to_string().contains("thread not suspended"), "{e}");
    }

    #[tokio::test]
    async fn an_app_that_closes_the_connection_is_named_as_having_a_debugger_attached() {
        let (a, b) = tokio::io::duplex(64);
        drop(b);
        let e = Jdwp::connect(a).await.err().unwrap();
        assert!(e.to_string().contains("another debugger"), "{e}");
    }

    #[tokio::test]
    async fn bytes_are_written_to_the_array_in_chunks() {
        let mut array = vec![b'['];
        array.extend_from_slice(&0x30u64.to_be_bytes());
        let mut j = connected(vec![
            Step::Reply(1, 7, sizes_reply()),
            Step::Reply(4, 1, array),
            Step::Reply(13, 3, Vec::new()),
            Step::Reply(13, 3, Vec::new()),
        ])
        .await;
        let data = vec![7u8; WRITE_CHUNK + 5];
        assert_eq!(j.bytes(1, &data).await.unwrap(), 0x30);
    }

    #[tokio::test]
    async fn a_reader_that_is_done_says_so_to_the_app_before_it_closes() {
        let mut j = connected(vec![
            Step::Reply(1, 7, sizes_reply()),
            Step::Reply(1, 6, Vec::new()),
        ])
        .await;
        j.dispose().await.unwrap();
    }

    #[tokio::test]
    async fn an_app_that_stops_answering_is_an_error_after_the_limit_and_not_a_wait_without_end() {
        let (a, mut b) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let mut hello = [0u8; 14];
            b.read_exact(&mut hello).await.unwrap();
            b.write_all(&hello).await.unwrap();
            let mut head = [0u8; 11];
            b.read_exact(&mut head).await.unwrap();
            let mut p = 31u32.to_be_bytes().to_vec();
            p.extend_from_slice(&head[4..8]);
            p.extend_from_slice(&[0x80, 0, 0]);
            p.extend_from_slice(&sizes_reply());
            b.write_all(&p).await.unwrap();
            std::future::pending::<()>().await;
        });
        let mut j = Jdwp::connect(a).await.unwrap();
        j.limit = Duration::from_millis(50);
        let e = j.class("Lx;").await.unwrap_err();
        assert!(e.to_string().contains("did not answer"), "{e}");
    }
}
