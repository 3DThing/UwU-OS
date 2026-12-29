use std::{
    fs,
    io::{self, Read},
    os::fd::AsRawFd,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use gstreamer::{self as gst, prelude::*};
use gstreamer_app as app;

const PRODUCER: &str = "uwu-capture";
const CONSUMER: &str = "uwu-recorder";
const STARTUP: Duration = Duration::from_secs(8);
const FINALIZE: Duration = Duration::from_secs(8);

#[derive(Clone, Copy)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

struct Frame {
    pixels: Arc<Vec<u8>>,
    elapsed: Duration,
}

struct Pixels(Arc<Vec<u8>>);

impl AsRef<[u8]> for Pixels {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

#[derive(Clone, Copy, Default)]
pub struct Audio {
    pub microphone: bool,
    pub system: bool,
}

pub struct Recording {
    frames: Option<SyncSender<Frame>>,
    last_sent: Option<(std::sync::Weak<Vec<u8>>, Duration)>,
    pub size: Size,
    queued: Arc<AtomicUsize>,
    worker: thread::JoinHandle<()>,
}

impl Recording {
    pub fn start(
        size: Size,
        audio: Audio,
        ready: impl FnOnce() + Send + 'static,
        finished: impl FnOnce(io::Result<PathBuf>) + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(2);
        let queued = Arc::new(AtomicUsize::new(0));
        let pending = queued.clone();
        let worker = thread::Builder::new()
            .name("uwu-pipewire".into())
            .spawn(move || {
                finished(record(size, audio, receiver, pending, ready));
            })?;
        Ok(Self {
            frames: Some(sender),
            last_sent: None,
            size,
            queued,
            worker,
        })
    }

    pub fn has_capacity(&self) -> bool {
        self.frames.is_some() && self.queued.load(Ordering::Relaxed) < 2
    }

    pub fn send(&mut self, pixels: Arc<Vec<u8>>, elapsed: Duration) {
        if let Some(frames) = &self.frames {
            // Cached frames share an Arc. Keep occasional timestamps for audio
            // interleaving and limit the trailing gap when recording stops.
            let current = Arc::downgrade(&pixels);
            if let Some((previous, time)) = &self.last_sent
                && current.ptr_eq(previous)
                && elapsed.saturating_sub(*time) < Duration::from_millis(100)
            {
                return;
            }
            self.queued.fetch_add(1, Ordering::Relaxed);
            if frames.try_send(Frame { pixels, elapsed }).is_err() {
                self.queued.fetch_sub(1, Ordering::Relaxed);
            } else {
                self.last_sent = Some((current, elapsed));
            }
        }
    }

    pub fn stop(&mut self) {
        self.frames = None;
    }

    pub fn finish(mut self) {
        self.stop();
        let _ = self.worker.join();
    }
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Pipeline(gst::Pipeline);

impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

fn program(name: impl AsRef<std::ffi::OsStr>, private: &Path) -> Command {
    let mut command = Command::new(name);
    command
        .env("PIPEWIRE_RUNTIME_DIR", private)
        .env("PIPEWIRE_REMOTE", "pipewire-0");
    command
}

fn start_daemon(private: &Path) -> io::Result<Process> {
    let config = private.join("uwu-pipewire.conf");
    fs::write(&config, include_str!("pipewire.conf"))?;
    program("pipewire", private)
        .arg("-c")
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map(Process)
        .map_err(|error| io::Error::other(format!("PipeWire: {error}")))
}

fn connect(private: &Path, daemon: &mut Process) -> io::Result<UnixStream> {
    let until = Instant::now() + STARTUP;
    loop {
        if let Ok(stream) = UnixStream::connect(private.join("pipewire-0")) {
            return Ok(stream);
        }
        if daemon.0.try_wait()?.is_some() || Instant::now() >= until {
            return Err(io::Error::other("PipeWire не открыл поток захвата"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn link(private: &Path, consumer: &mut Process, pipeline: &gst::Pipeline) -> io::Result<()> {
    let until = Instant::now() + STARTUP;
    loop {
        check_bus(pipeline)?;
        if consumer.0.try_wait()?.is_some() || Instant::now() >= until {
            return Err(io::Error::other("Не удалось подключить кодер к PipeWire"));
        }
        let mut link = Process(
            program("pw-link", private)
                .args([
                    &format!("{PRODUCER}:capture_1"),
                    &format!("{CONSUMER}:input_1"),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        loop {
            if let Some(status) = link.0.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                break;
            }
            check_bus(pipeline)?;
            if consumer.0.try_wait()?.is_some() || Instant::now() >= until {
                return Err(io::Error::other("Истекло время подключения pw-link"));
            }
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn gst_error(message: &gst::message::Error) -> io::Error {
    io::Error::other(message.error().to_string())
}

fn check_bus(pipeline: &gst::Pipeline) -> io::Result<()> {
    let bus = pipeline.bus().expect("pipeline bus");
    while let Some(message) = bus.pop() {
        if let gst::MessageView::Error(error) = message.view() {
            return Err(gst_error(error));
        }
    }
    Ok(())
}

fn record(
    size: Size,
    audio: Audio,
    frames: mpsc::Receiver<Frame>,
    queued: Arc<AtomicUsize>,
    ready: impl FnOnce(),
) -> io::Result<PathBuf> {
    gst::init().map_err(io::Error::other)?;
    let mut file = tempfile::Builder::new()
        .prefix("uwu-recording-")
        .suffix(".mp4.partial")
        .tempfile_in(crate::destination(true)?)?;
    let result = (|| -> io::Result<()> {
        let private = tempfile::tempdir()?;
        let mut daemon = start_daemon(private.path())?;
        let connection = connect(private.path(), &mut daemon)?;
        let producer = Pipeline(gst::Pipeline::new());
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", size.width)
            .field("height", size.height)
            .field("framerate", gst::Fraction::new(30, 1))
            .build();
        let source = app::AppSrc::builder()
            .caps(&caps)
            .is_live(true)
            .format(gst::Format::Time)
            .max_bytes(0)
            .max_buffers(2)
            .leaky_type(app::AppLeakyType::Upstream)
            .build();
        // AppSrc owns the incoming buffers. It cannot provide buffers from the sink's
        // PipeWire pool, so it does not need to negotiate upstream allocation.
        let allocation = gst::ElementFactory::make("identity")
            .property("drop-allocation", true)
            .build()
            .map_err(io::Error::other)?;
        let sink = gst::ElementFactory::make("pipewiresink")
            .property_from_str("mode", "provide")
            .property_from_str(
                "stream-properties",
                "props,node.name=uwu-capture,media.class=Video/Source",
            )
            .property("sync", false)
            .property("fd", connection.as_raw_fd())
            .build()
            .map_err(io::Error::other)?;
        producer
            .0
            .add_many([source.upcast_ref(), &allocation, &sink])
            .map_err(io::Error::other)?;
        gst::Element::link_many([source.upcast_ref(), &allocation, &sink])
            .map_err(io::Error::other)?;
        producer
            .0
            .set_state(gst::State::Playing)
            .map_err(io::Error::other)?;
        let sibling = std::env::current_exe()?.with_file_name("uwu-screenshot");
        let mut command = program(
            if sibling.is_file() {
                sibling.as_os_str()
            } else {
                std::ffi::OsStr::new("uwu-screenshot")
            },
            private.path(),
        );
        command
            .env("UWU_RECORD_MIC", if audio.microphone { "1" } else { "0" })
            .env("UWU_RECORD_SYSTEM", if audio.system { "1" } else { "0" });
        let mut consumer = Process(
            command
                .arg("--record-stream")
                .stdin(Stdio::piped())
                .stdout(Stdio::from(file.reopen()?))
                .stderr(Stdio::piped())
                .spawn()?,
        );
        let diagnostics = Arc::new(Mutex::new(Vec::<u8>::new()));
        if let Some(mut stderr) = consumer.0.stderr.take() {
            let diagnostics = diagnostics.clone();
            thread::Builder::new()
                .name("uwu-recorder-stderr".into())
                .spawn(move || {
                    let mut chunk = [0u8; 4096];
                    loop {
                        match stderr.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(count) => {
                                let Ok(mut tail) = diagnostics.lock() else {
                                    break;
                                };
                                tail.extend_from_slice(&chunk[..count]);
                                let excess = tail.len().saturating_sub(8192);
                                tail.drain(..excess);
                            }
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                })?;
        }
        link(private.path(), &mut consumer, &producer.0)?;
        fs::remove_file(private.path().join("pipewire-0"))?;
        ready();
        let mut sent = false;
        loop {
            check_bus(&producer.0)?;
            if consumer.0.try_wait()?.is_some() {
                return Err(consumer_error(&diagnostics));
            }
            let frame = match frames.recv_timeout(Duration::from_millis(150)) {
                Ok(frame) => frame,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => continue,
            };
            queued.fetch_sub(1, Ordering::Relaxed);
            let mut buffer = gst::Buffer::from_slice(Pixels(frame.pixels));
            let sample = buffer.get_mut().expect("new buffer");
            sample.set_pts(gst::ClockTime::from_nseconds(
                frame.elapsed.as_nanos() as u64
            ));
            sample.set_duration(gst::ClockTime::from_nseconds(1_000_000_000 / 30));
            source.push_buffer(buffer).map_err(io::Error::other)?;
            sent = true;
        }
        drop(consumer.0.stdin.take());
        let until = Instant::now() + FINALIZE;
        loop {
            if let Some(status) = consumer.0.try_wait()? {
                if !status.success() {
                    return Err(consumer_error(&diagnostics));
                }
                break;
            }
            if Instant::now() >= until {
                return Err(io::Error::other("Кодер не завершил контейнер MP4"));
            }
            thread::sleep(Duration::from_millis(20));
        }
        if !sent || file.as_file_mut().metadata()?.len() == 0 {
            return Err(io::Error::other("Поток не содержит кадров"));
        }
        Ok(())
    })();
    match result {
        Ok(()) => crate::publish(file, "mp4"),
        Err(error) => Err(crate::preserve_capture(file, error)),
    }
}

fn consumer_error(diagnostics: &Mutex<Vec<u8>>) -> io::Error {
    let tail = diagnostics
        .lock()
        .map(|tail| tail.clone())
        .unwrap_or_default();
    let message = String::from_utf8_lossy(&tail);
    let message = message.trim();
    io::Error::other(if message.is_empty() {
        "Процесс записи завершился преждевременно"
    } else {
        message
    })
}

pub fn receive_stream() -> io::Result<()> {
    gst::init().map_err(io::Error::other)?;
    // A copy into pipewiresink's raw-video pool can omit the producer PTS.
    // Timestamp at reception, before the leaky encoding queue, using the pipeline clock.
    let mut description = concat!(
        "pipewiresrc do-timestamp=true max-buffers=6 target-object=uwu-capture ",
        "stream-properties=\"props,node.name=uwu-recorder\" ",
        "! queue max-size-buffers=3 max-size-bytes=0 max-size-time=0 leaky=downstream ",
        "! videoconvert ! video/x-raw,format=Y444 ",
        "! x264enc speed-preset=ultrafast tune=zerolatency pass=quant quantizer=0 threads=3 ! mux. mp4mux name=mux ! fdsink fd=1 sync=false",
    )
    .to_owned();
    let microphone = std::env::var("UWU_RECORD_MIC").as_deref() == Ok("1");
    let system = std::env::var("UWU_RECORD_SYSTEM").as_deref() == Ok("1");
    if microphone || system {
        description.push_str(
            " audiomixer name=mix ! audioconvert ! audioresample ! avenc_aac bitrate=192000 ! queue ! mux. ",
        );
        if microphone {
            description.push_str(
                " pulsesrc do-timestamp=true ! queue ! audioconvert ! audioresample ! mix. ",
            );
        }
        if system {
            let output = Command::new("pactl").arg("get-default-sink").output()?;
            if !output.status.success() {
                return Err(io::Error::other(
                    "Не удалось определить системный аудиовыход",
                ));
            }
            let sink = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if sink.is_empty()
                || !sink
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            {
                return Err(io::Error::other("Некорректное имя аудиовыхода"));
            }
            description.push_str(&format!(" pulsesrc device={sink}.monitor do-timestamp=true ! queue ! audioconvert ! audioresample ! mix. "));
        }
    }
    let pipeline = Pipeline(
        gst::parse_launch(&description)
            .map_err(io::Error::other)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| io::Error::other("Не удалось создать конвейер записи"))?,
    );
    pipeline
        .0
        .set_state(gst::State::Playing)
        .map_err(io::Error::other)?;
    let bus = pipeline.0.bus().expect("pipeline bus");
    let (closed, stop) = mpsc::channel();
    thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = closed.send(());
    });
    let mut requested_eos = false;
    loop {
        if !requested_eos && stop.try_recv().is_ok() {
            requested_eos = true;
            if !pipeline.0.send_event(gst::event::Eos::new()) {
                return Err(io::Error::other("Не удалось закрыть поток PipeWire"));
            }
        }
        if let Some(message) = bus.timed_pop(gst::ClockTime::from_mseconds(50)) {
            match message.view() {
                gst::MessageView::Eos(_) => return Ok(()),
                gst::MessageView::Error(error) => return Err(gst_error(error)),
                _ => {}
            }
        }
    }
}

#[test]
fn cached_frames_are_throttled_but_changes_are_immediate() {
    let (sender, receiver) = mpsc::sync_channel(4);
    let mut recording = Recording {
        frames: Some(sender),
        last_sent: None,
        size: Size {
            width: 1,
            height: 1,
        },
        queued: Arc::new(AtomicUsize::new(0)),
        worker: thread::spawn(|| {}),
    };
    let pixels = Arc::new(vec![0; 4]);
    for ms in [0, 33, 66, 100] {
        recording.send(pixels.clone(), Duration::from_millis(ms));
    }
    recording.send(Arc::new(vec![1; 4]), Duration::from_millis(133));
    recording.finish();
    let times: Vec<_> = receiver
        .iter()
        .map(|frame| frame.elapsed.as_millis())
        .collect();
    assert_eq!(times, [0, 100, 133]);
}
