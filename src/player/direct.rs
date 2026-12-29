//! Native libmpv stream callbacks for SoundCloud VOD. Only opaque handles enter
//! the player. The signed CDN URLs never become a listener, a playlist on disk,
//! or an argument of a child process.
use super::{Arc, Duration, Mpv, Mutex, Ordering};
use crate::network::{self, Dispatch};
use libmpv2_sys as ffi;
use reqwest::{Url, blocking::Client, redirect};
use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    io::Read,
    sync::{LazyLock, OnceLock, atomic::AtomicBool, mpsc},
};

const MANIFEST: usize = 2 << 20;
const SEGMENT: usize = 8 << 20;
const MAX_SEGMENTS: usize = 4096;
const INVALID: &str = "Некорректный адрес или формат потока SoundCloud.";
const UNAVAILABLE: &str = "Не удалось получить аудио SoundCloud.";
type Result<T> = std::result::Result<T, &'static str>;

fn allowed(u: &Url) -> bool {
    network::routed(u)
        && u.username().is_empty()
        && u.password().is_none()
        && u.host_str().is_some_and(|h| {
            h.ends_with(".sndcdn.com") || h == "playback.media-streaming.soundcloud.cloud"
        })
}

fn client() -> Result<&'static Client> {
    static HTTP: OnceLock<Option<Client>> = OnceLock::new();
    HTTP.get_or_init(|| {
        network::client()
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(14))
            .build()
            .ok()
    })
    .as_ref()
    .ok_or(UNAVAILABLE)
}

fn get(mut url: Url, limit: usize) -> Result<(Url, Vec<u8>)> {
    for _ in 0..=4 {
        if !allowed(&url) {
            return Err(INVALID);
        }
        let response = client()?
            .get(url.clone())
            .timeout(Duration::from_secs(14))
            .transmit()
            .map_err(|_| UNAVAILABLE)?;
        if response.status().is_redirection() {
            let path = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(INVALID)?;
            url = url.join(path).map_err(|_| INVALID)?;
            continue;
        }
        if response.status() != reqwest::StatusCode::OK
            || response.content_length().is_some_and(|n| n > limit as u64)
        {
            return Err(UNAVAILABLE);
        }
        let mut bytes = Vec::new();
        response
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| UNAVAILABLE)?;
        if bytes.is_empty() || bytes.len() > limit {
            return Err(INVALID);
        }
        return Ok((url, bytes));
    }
    Err(INVALID)
}

struct Part {
    url: Url,
    seconds: f64,
}

struct Playlist {
    parts: Vec<Part>,
    failed: Arc<AtomicBool>,
    #[cfg(test)]
    fixture: Option<Vec<Vec<u8>>>,
}

// SoundCloud's /media/<first>/<last>/... uses inclusive byte bounds.
// HLS streams without those hints gain a seek index as they are read.
fn byte_offsets(parts: &[Part]) -> Vec<u64> {
    let mut offsets = vec![0];
    for part in parts {
        let bounds = || {
            let mut path = part
                .url
                .path_segments()?
                .skip_while(|v| *v != "media")
                .skip(1);
            let start = path.next()?.parse::<u64>().ok()?;
            let end = path.next()?.parse::<u64>().ok()?.checked_add(1)?;
            (end > start && end - start <= SEGMENT as u64 && start == *offsets.last()?)
                .then_some(end)
        };
        let Some(end) = bounds() else {
            break;
        };
        offsets.push(end);
    }
    offsets
}

fn part_url(base: &Url, path: &str) -> Result<Url> {
    let url = base.join(path).map_err(|_| INVALID)?;
    if !allowed(&url) || url.as_str().len() > 8192 {
        return Err(INVALID);
    }
    Ok(url)
}

// A valid but unsupported HLS feature stays with mpv's own demuxer. Invalid
// origins or malformed data are errors, never a reason to follow arbitrary URLs.
fn parse(base: &Url, text: &str) -> Result<Option<Playlist>> {
    let mut lines = text.trim().trim_start_matches('\u{feff}').lines();
    if lines.next() != Some("#EXTM3U") {
        return Err(INVALID);
    }
    let mut parts = Vec::new();
    let mut pending = None;
    let (mut init, mut end, mut native) = (false, false, false);
    for line in lines.map(str::trim).filter(|s| !s.is_empty()) {
        if line == "#EXT-X-ENDLIST" {
            end = true;
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            let t = value
                .split(',')
                .next()
                .ok_or(INVALID)?
                .parse::<f64>()
                .map_err(|_| INVALID)?;
            if !(0.0 < t && t <= 3600.0) || pending.replace(t).is_some() {
                return Err(INVALID);
            }
        } else if line.starts_with("#") {
            if let Some((_, rest)) = line.split_once("URI=\"") {
                let (uri, _) = rest.split_once('"').ok_or(INVALID)?;
                let url = part_url(base, uri)?;
                if line.starts_with("#EXT-X-MAP:")
                    && parts.is_empty()
                    && !line.contains("BYTERANGE")
                {
                    init = true;
                    parts.push(Part { url, seconds: 0. });
                } else {
                    native = true;
                }
            } else if [
                "#EXT-X-KEY:",
                "#EXT-X-DISCONTINUITY",
                "#EXT-X-BYTERANGE:",
                "#EXT-X-STREAM-INF:",
                "#EXT-X-MAP:",
                "#EXT-X-GAP",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
            {
                native = true;
            }
        } else {
            let url = part_url(base, line)?;
            if parts.len() >= MAX_SEGMENTS || end {
                return Err(INVALID);
            }
            if let Some(seconds) = pending.take() {
                parts.push(Part { url, seconds });
            } else if !native {
                return Err(INVALID);
            }
        }
    }
    if native || !end {
        return Ok(None);
    }
    if parts.len() <= usize::from(init) || pending.is_some() {
        return Err(INVALID);
    }
    Ok(Some(Playlist {
        parts,
        failed: Default::default(),
        #[cfg(test)]
        fixture: None,
    }))
}

static LIVE: LazyLock<Mutex<HashMap<String, Arc<Playlist>>>> = LazyLock::new(Default::default);

pub(super) struct Source {
    key: Option<String>,
    path: String,
    pub(super) duration: Option<f64>,
    failed: Arc<AtomicBool>,
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(k) = &self.key
            && let Ok(mut live) = LIVE.lock()
        {
            live.remove(k);
        }
    }
}

impl Source {
    pub(super) fn path(&self) -> &str {
        &self.path
    }
    pub(super) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    pub(super) fn native(url: Url) -> Arc<Self> {
        Arc::new(Self {
            key: None,
            path: url.into(),
            duration: None,
            failed: Default::default(),
        })
    }
    fn register(playlist: Playlist) -> Result<Arc<Self>> {
        let id = gtk::glib::uuid_string_random().to_string();
        let path = format!("cwseg://{id}");
        let duration = Some(playlist.parts.iter().map(|p| p.seconds).sum());
        let failed = playlist.failed.clone();
        LIVE.lock()
            .map_err(|_| UNAVAILABLE)?
            .insert(id.clone(), Arc::new(playlist));
        Ok(Arc::new(Self {
            key: Some(id),
            path,
            duration,
            failed,
        }))
    }

    pub(super) fn prepare(url: Url) -> Result<Arc<Self>> {
        if !network::direct() || url.scheme() == "file" || !ENABLED.load(Ordering::Acquire) {
            return Ok(Self::native(url));
        }
        if !allowed(&url) {
            return Err(INVALID);
        }
        let (base, bytes) = get(url.clone(), MANIFEST)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| INVALID)?;
        match parse(&base, text)? {
            Some(playlist) => Self::register(playlist),
            None => Ok(Self::native(url)),
        }
    }
}

// One cursor per mpv stream. The callback thread owns a single bounded segment
// at a time. cancel_fn runs independently and never waits on the cursor lock.
struct Cursor {
    offsets: Vec<u64>,
    pos: u64,
    index: usize,
    bytes: Vec<u8>,
}
struct Stream {
    list: Arc<Playlist>,
    cursor: Mutex<Cursor>,
    cancelled: AtomicBool,
}

impl Stream {
    fn fill(&self, cursor: &mut Cursor, index: usize) -> Option<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return None;
        }
        if cursor.index == index && !cursor.bytes.is_empty() {
            return Some(());
        }
        let list = self.list.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        gtk::gio::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(data) = list.fixture.as_ref() {
                let _ = tx.send(data.get(index).cloned());
                return;
            }
            let bytes = list
                .parts
                .get(index)
                .and_then(|part| get(part.url.clone(), SEGMENT).ok().map(|(_, data)| data));
            let _ = tx.send(bytes);
        });
        let bytes = loop {
            if self.cancelled.load(Ordering::Acquire) {
                return None;
            }
            match rx.recv_timeout(Duration::from_millis(35)) {
                Ok(data) => break data?,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        };
        let end = cursor.offsets.get(index)?.checked_add(bytes.len() as u64)?;
        if let Some(expected) = cursor.offsets.get(index + 1) {
            if end != *expected {
                return None;
            }
        } else {
            cursor.offsets.push(end);
        }
        cursor.index = index;
        cursor.bytes = bytes;
        Some(())
    }
    fn size(&self, c: &Cursor) -> Option<u64> {
        c.offsets.get(self.list.parts.len()).copied()
    }
    fn read(&self, target: &mut [u8]) -> Option<usize> {
        let mut c = self.cursor.lock().ok()?;
        if self.cancelled.load(Ordering::Acquire) {
            return None;
        }
        let i = c.offsets.partition_point(|v| *v <= c.pos).checked_sub(1)?;
        if i == self.list.parts.len() {
            return Some(0);
        }
        self.fill(&mut c, i)?;
        let offset = c.pos.checked_sub(*c.offsets.get(i)?)?;
        let n = c.bytes.get(offset as usize..)?.read(target).ok()?;
        c.pos += n as u64;
        Some(n)
    }
}

// Gapless playback can reuse a warmed source on another mpv instance.
// If registration ever fails, use native mpv URLs for all subsequent loads.
static ENABLED: AtomicBool = AtomicBool::new(true);

pub(super) fn install(m: &Mpv) {
    // SAFETY: only static callbacks are registered. No caller-owned user data
    // is referenced after this call, including during asynchronous shutdown.
    let status = unsafe {
        ffi::mpv_stream_cb_add_ro(
            m.ctx.as_ptr(),
            c"cwseg".as_ptr(),
            std::ptr::null_mut(),
            Some(open),
        )
    };
    if status < 0 {
        ENABLED.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn open(
    _: *mut c_void,
    uri: *mut c_char,
    info: *mut ffi::mpv_stream_cb_info,
) -> i32 {
    let lookup = || {
        // SAFETY: mpv passes a NUL-terminated URI valid during this call.
        let name = unsafe { CStr::from_ptr(uri) }.to_str().ok()?;
        let key = name.strip_prefix("cwseg://")?;
        let list = LIVE.lock().ok()?.get(key)?.clone();
        let offsets = byte_offsets(&list.parts);
        Some(Stream {
            list,
            cursor: Mutex::new(Cursor {
                pos: 0,
                index: 0,
                bytes: Vec::new(),
                offsets,
            }),
            cancelled: AtomicBool::new(false),
        })
    };
    let Some(stream) = lookup() else {
        return ffi::mpv_error_MPV_ERROR_LOADING_FAILED;
    };
    // SAFETY: mpv owns this cookie until its single close_fn invocation. mpv
    // serializes close against all other callbacks, including cancellation.
    unsafe {
        info.write(ffi::mpv_stream_cb_info {
            cookie: Box::into_raw(Box::new(stream)).cast(),
            read_fn: Some(read),
            seek_fn: Some(seek),
            size_fn: Some(size),
            close_fn: Some(close),
            cancel_fn: Some(cancel),
        })
    };
    0
}

unsafe extern "C" fn read(cookie: *mut c_void, buf: *mut c_char, count: u64) -> i64 {
    if count == 0 {
        return 0;
    }
    // SAFETY: mpv provides count writable bytes and the cookie from open.
    let stream = unsafe { &*cookie.cast::<Stream>() };
    let target = unsafe {
        std::slice::from_raw_parts_mut(buf.cast::<u8>(), count.min(SEGMENT as u64) as usize)
    };
    match stream.read(target) {
        Some(n) => n as i64,
        None => {
            if !stream.cancelled.load(Ordering::Acquire) {
                stream.list.failed.store(true, Ordering::Release);
            }
            -1
        }
    }
}
unsafe extern "C" fn seek(cookie: *mut c_void, pos: i64) -> i64 {
    let stream = unsafe { &*cookie.cast::<Stream>() };
    if pos < 0 || stream.cancelled.load(Ordering::Acquire) {
        return -1;
    }
    let Ok(mut c) = stream.cursor.lock() else {
        return -1;
    };
    // A speculative end-of-file probe must never fetch intervening segments.
    // Unknown-size VOD supports seeking through its already indexed prefix.
    if c.offsets.last().is_none_or(|len| pos as u64 > *len) {
        return -1;
    }
    c.pos = pos as u64;
    pos
}
unsafe extern "C" fn size(cookie: *mut c_void) -> i64 {
    let stream = unsafe { &*cookie.cast::<Stream>() };
    stream
        .cursor
        .lock()
        .ok()
        .and_then(|c| stream.size(&c))
        .map_or(ffi::mpv_error_MPV_ERROR_UNSUPPORTED as i64, |n| n as i64)
}
unsafe extern "C" fn cancel(cookie: *mut c_void) {
    unsafe { &*cookie.cast::<Stream>() }
        .cancelled
        .store(true, Ordering::Release)
}
unsafe extern "C" fn close(cookie: *mut c_void) {
    // SAFETY: pairs with Box::into_raw in open, after the last callback.
    drop(unsafe { Box::from_raw(cookie.cast::<Stream>()) });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn base() -> Url {
        Url::parse("https://playback.media-streaming.soundcloud.cloud/demo/index.m3u8").unwrap()
    }
    const PACKED: &str = "#EXTM3U\n#EXTINF:2,\n/media/0/2/a.mp3?s=abc\n#EXTINF:1.75,\n/media/3/6/a.mp3?s=abc\n#EXT-X-ENDLIST";
    #[test]
    fn manifest_origins_and_bounds() {
        for path in [
            "http://i1.sndcdn.com/demo",
            "https://api.soundcloud.com/me",
            "https://127.0.0.1/",
            "https://x.sndcdn.com.example.com/a",
            "file:///tmp/x",
            "https://u:pw@i.sndcdn.com/test",
        ] {
            assert!(parse(&base(), &PACKED.replace("/media/3/6/a.mp3?s=abc", path)).is_err());
        }
        assert!(parse(&base(), &PACKED.replace("1.75", "NaN")).is_err());
        assert!(parse(&base(), &PACKED.replace("1.75", "-9")).is_err());
        assert!(
            parse(&base(), &PACKED.replace("#EXT-X-ENDLIST", ""))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            byte_offsets(
                &parse(&base(), &PACKED.replace("/3/6/", "/4/6/"))
                    .unwrap()
                    .unwrap()
                    .parts
            ),
            vec![0, 3]
        );
        assert!(
            parse(
                &base(),
                &PACKED.replace("#EXTM3U", "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"")
            )
            .unwrap()
            .is_none()
        );
        assert!(
            parse(
                &base(),
                &PACKED.replace(
                    "#EXTM3U",
                    "#EXTM3U\n#EXT-X-MAP:URI=\"https://evil.invalid/init\""
                )
            )
            .is_err()
        );
    }
    #[test]
    fn end_probe_does_not_fetch_unindexed_segments() {
        let list = parse(&base(), &PACKED.replace("media/", "part/"))
            .unwrap()
            .unwrap();
        let source = Source::register(list).unwrap();
        let uri = std::ffi::CString::new(source.path()).unwrap();
        unsafe {
            let mut out = std::mem::MaybeUninit::uninit();
            assert_eq!(
                open(
                    std::ptr::null_mut(),
                    uri.as_ptr().cast_mut(),
                    out.as_mut_ptr()
                ),
                0
            );
            let cookie = out.assume_init().cookie;
            assert_eq!(size(cookie), ffi::mpv_error_MPV_ERROR_UNSUPPORTED as i64);
            assert_eq!(seek(cookie, i64::MAX), -1);
            assert_eq!(seek(cookie, 0), 0);
            close(cookie);
        }
    }

    #[test]
    fn seek_cancel_and_release() {
        let mut list = parse(&base(), PACKED).unwrap().unwrap();
        list.fixture = Some(vec![b"abc".to_vec(), b"defg".to_vec()]);
        let source = Source::register(list).unwrap();
        let key = source.key.clone().unwrap();
        // An opaque UUID may itself contain the hex sequence "abc".
        assert!(gtk::glib::uuid_string_is_valid(&key));
        assert_eq!(source.path(), format!("cwseg://{key}"));
        let uri = std::ffi::CString::new(format!("cwseg://{key}")).unwrap();
        unsafe {
            let mut out = std::mem::MaybeUninit::uninit();
            let start = |p| open(std::ptr::null_mut(), uri.as_ptr().cast_mut(), p);
            assert_eq!(start(out.as_mut_ptr()), 0);
            let cookie = out.assume_init().cookie;
            let mut data = [0_u8; 3];
            assert_eq!(size(cookie), 7);
            assert_eq!(seek(cookie, 4), 4);
            assert_eq!(read(cookie, data.as_mut_ptr().cast(), 3), 3);
            assert_eq!(&data, b"efg");
            assert_eq!(read(cookie, data.as_mut_ptr().cast(), 3), 0);
            assert_eq!(seek(cookie, 8), -1);
            drop(source);
            assert_ne!(start(out.as_mut_ptr()), 0);
            assert_eq!(seek(cookie, 0), 0);
            assert_eq!(read(cookie, data.as_mut_ptr().cast(), 3), 3);
            assert_eq!(&data, b"abc");
            cancel(cookie);
            assert_eq!(read(cookie, data.as_mut_ptr().cast(), 3), -1);
            close(cookie);
        }
    }

    #[test]
    #[ignore = "Requires ffmpeg and libmpv, synthetic silence only"]
    fn synthetic_hls_playback() {
        use std::{process::Command, time::Instant};
        for format in ["mp3", "adts", "mp4", "mpegts"] {
            let mut cmd = Command::new("ffmpeg");
            cmd.args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=stereo",
                "-t",
                "5",
                "-c:a",
                if format == "mp3" { "libmp3lame" } else { "aac" },
                "-b:a",
                "128k",
                "-f",
                format,
            ]);
            if format == "mp4" {
                cmd.args([
                    "-movflags",
                    "empty_moov+default_base_moof",
                    "-frag_duration",
                    "1000000",
                ]);
            } else if format == "mpegts" {
                cmd.args(["-muxdelay", "0"]);
            }
            let out = cmd.arg("pipe:1").output().unwrap();
            assert!(out.status.success());
            let bytes = out.stdout;
            let mut data = Vec::new();
            let mut manifest = String::from("#EXTM3U\n");
            let mut cuts = if format == "mp4" {
                manifest.push_str("#EXT-X-MAP:URI=\"init.mp4\"\n");
                let cuts: Vec<_> = bytes
                    .windows(4)
                    .enumerate()
                    .filter(|(_, s)| *s == b"moof")
                    .map(|(i, _)| i - 4)
                    .collect();
                data.push(bytes[..cuts[0]].to_vec());
                cuts
            } else if format == "mpegts" {
                let mut cuts = vec![0];
                for (i, p) in bytes.chunks_exact(188).enumerate() {
                    if i * 188 > bytes.len() / 2 && p[1] & 31 == 0 && p[2] == 0 {
                        cuts.push(i * 188);
                        break;
                    }
                }
                cuts
            } else {
                vec![0, bytes.len() / 2]
            };
            cuts.push(bytes.len());
            assert!(cuts.len() >= 3);
            for (index, pair) in cuts.windows(2).enumerate() {
                let (s, e) = (pair[0], pair[1]);
                let name = match format {
                    "mp4" => format!("{index}.m4s"),
                    "mpegts" => format!("{index}.ts"),
                    _ => format!("/media/{s}/{}/{index}.{format}", e - 1),
                };
                manifest.push_str(&format!(
                    "#EXTINF:{},\n{name}\n",
                    if format == "mp4" { 1.0 } else { 2.5 }
                ));
                data.push(bytes[s..e].to_vec());
            }
            manifest.push_str("#EXT-X-ENDLIST\n");
            let mut p = parse(&base(), &manifest).unwrap().unwrap();
            p.fixture = Some(data);
            let source = Source::register(p).unwrap();
            let m = crate::player::engine().unwrap();
            m.command("loadfile", &[source.path(), "replace"]).unwrap();
            let start = Instant::now();
            let mut loaded = false;
            while start.elapsed() < Duration::from_secs(5) {
                if let Some(Ok(libmpv2::events::Event::FileLoaded)) = m.wait_event(0.1) {
                    loaded = true;
                    break;
                }
            }
            assert!(loaded, "{format}");
            assert!(source.duration.unwrap() >= 4., "{format}");
            assert_eq!(
                m.get_property::<String>("seekable").unwrap(),
                "yes",
                "{format}"
            );
            m.command("seek", &["3.1", "absolute+exact"]).unwrap();
            let mut position = 0.;
            for _ in 0..60 {
                std::thread::sleep(Duration::from_millis(25));
                position = m.get_property::<f64>("time-pos").unwrap_or(0.);
                if position >= 3.2 {
                    break;
                }
            }
            assert!(position >= 3.2, "{format} position {position}");
            m.command("stop", &[]).unwrap();
        }
    }
}
