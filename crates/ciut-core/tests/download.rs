//! Runs the installed yt-dlp and FFmpeg against a server on this computer:
//! `cargo test -p ciut-core --test download -- --ignored`

use std::{
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::{TcpListener, TcpStream},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, mpsc::channel},
    thread,
    time::Duration,
};

use ciut_core::{
    CancelToken, Destination, Error, EventKind, Outcome, Queue,
    download::{
        AudioFormat, Container, Download, DownloadError, DownloadUrl, Format, Found, Source,
        inspect,
    },
};

/// `http://127.0.0.1:{port}`. Under `/slow`, the same files arrive with 400 KB per second.
static SITE: LazyLock<String> = LazyLock::new(|| {
    let folder = make_files();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let folder = folder.clone();
            // A client that stops early is part of the tests.
            thread::spawn(move || answer(stream, &folder).is_ok());
        }
    });
    address
});

fn make_files() -> PathBuf {
    let folder = tempfile::tempdir().unwrap().keep();
    let ffmpeg = |arguments: &[&str]| {
        let status = Command::new("ffmpeg")
            .current_dir(&folder)
            .args(["-v", "error"])
            .args(arguments)
            .status()
            .expect("FFmpeg is not installed");
        assert!(status.success());
    };
    #[rustfmt::skip]
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=1280x720:rate=25", "-f", "lavfi", "-i", "sine",
        "-t", "10", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-c:a", "aac", "clip.mp4",
    ]);
    ffmpeg(&["-i", "clip.mp4", "-frames:v", "1", "thumb.jpg"]);
    #[rustfmt::skip]
    ffmpeg(&[
        "-i", "clip.mp4", "-filter_complex", "[0:v]split=2[a][b];[b]scale=640:360[c]",
        "-map", "[a]", "-map", "[c]", "-map", "0:a",
        "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-c:a", "copy",
        "-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod",
        "-var_stream_map", "v:0,agroup:a v:1,agroup:a a:0,agroup:a",
        "-master_pl_name", "master.m3u8", "-hls_segment_filename", "s%v_%d.ts", "v%v.m3u8",
    ]);
    let write = |name: &str, text: &str| fs::write(folder.join(name), text).unwrap();
    write("en.vtt", "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHello\n");
    write(
        "video.html",
        "<title>Lagu é/tes: 100% \"ok\"</title><video poster=\"thumb.jpg\">\
         <source src=\"master.m3u8\" type=\"application/x-mpegURL\">\
         <track kind=\"subtitles\" srclang=\"en\" src=\"en.vtt\"></video>",
    );
    write(
        "list.html",
        "<title>Clips</title><video src=\"clip.mp4\"></video><video src=\"master.m3u8\"></video>",
    );
    write("text.html", "<title>Text</title><p>No video here.</p>");
    folder
}

fn answer(mut stream: TcpStream, folder: &Path) -> std::io::Result<()> {
    let mut request = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    request.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let head = method == "HEAD";
    let (slow, name) = match path.strip_prefix("/slow") {
        Some(name) => (true, name.to_owned()),
        None => (false, path.to_owned()),
    };
    let mut start = 0;
    loop {
        let mut header = String::new();
        if request.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        let header = header.to_ascii_lowercase();
        if let Some(range) = header.strip_prefix("range: bytes=") {
            start = range.split('-').next().unwrap().parse().unwrap_or(0);
        }
    }
    let Ok(mut file) = fs::File::open(folder.join(name.trim_start_matches('/'))) else {
        return stream.write_all(b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n");
    };
    let length = file.metadata()?.len();
    let kind = match name.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("m3u8") => "application/x-mpegURL",
        Some("mp4") => "video/mp4",
        Some("jpg") => "image/jpeg",
        Some("vtt") => "text/vtt",
        _ => "video/mp2t",
    };
    let status = if start > 0 {
        format!(
            "206 Partial Content\r\nContent-Range: bytes {start}-{}/{length}",
            length - 1
        )
    } else {
        "200 OK".into()
    };
    write!(
        stream,
        "HTTP/1.0 {status}\r\nContent-Type: {kind}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n\r\n",
        length - start
    )?;
    if head {
        return Ok(());
    }
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = [0; 20_000];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        stream.write_all(&buffer[..read])?;
        if slow {
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn url(path: &str) -> DownloadUrl {
    DownloadUrl::parse(&format!("{}{path}", *SITE)).unwrap()
}

fn look(path: &str) -> ciut_core::Result<Found> {
    inspect(&url(path), &CancelToken::default())
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn inspects_a_video() {
    let Found::Video(video) = look("/video.html").unwrap() else {
        panic!("not a video");
    };
    assert!(video.title.starts_with("Lagu é/tes: 100% \"ok\""));
    let mp4: Vec<u32> = video
        .qualities
        .iter()
        .filter(|quality| quality.container == Container::Mp4)
        .map(|quality| quality.resolution)
        .collect();
    assert_eq!(mp4, [720, 360]);
    assert_eq!(video.subtitles[0].language, "en");
    assert!(video.has_thumbnail);
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn inspects_a_playlist() {
    let Found::Playlist(playlist) = look("/list.html").unwrap() else {
        panic!("not a playlist");
    };
    assert_eq!(playlist.title, "Clips");
    assert_eq!(playlist.entries.len(), 2);
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn explains_why_there_is_no_video() {
    let reason = |path| match look(path) {
        Err(Error::Download(reason)) => reason,
        other => panic!("{other:?}"),
    };
    assert_eq!(reason("/text.html"), DownloadError::NoVideo);
    assert_eq!(reason("/gone.html"), DownloadError::Unavailable);
    let closed = DownloadUrl::parse("http://127.0.0.1:1/").unwrap();
    assert!(matches!(
        inspect(&closed, &CancelToken::default()),
        Err(Error::Download(DownloadError::Network))
    ));
}

fn video(container: Container, resolution: u32) -> Format {
    Format::Video {
        container,
        max_resolution: Some(resolution),
    }
}

/// Runs a download, and cancels it at `stop_at` percent.
fn download(download: Download, folder: &Path, stop_at: u8) -> (Outcome, Vec<EventKind>) {
    let (sender, receiver) = channel();
    let queue = Queue::new(NonZeroUsize::MIN, move |event| {
        let _ = sender.send(event);
    });
    queue.submit(download.job(Destination::Folder(folder.into())).unwrap());
    let mut events = Vec::new();
    for event in receiver {
        match event.kind {
            EventKind::Finished(outcome) => return (outcome, events),
            EventKind::Progress(percent) if percent >= stop_at => queue.cancel_all(),
            _ => {}
        }
        events.push(event.kind);
    }
    unreachable!()
}

fn save(path: &str, format: Format, folder: &Path) -> Outcome {
    let source = url(path).into();
    download(Download { source, format }, folder, 101).0
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Codec types and heights, such as `video,360 audio`.
fn streams(path: &Path) -> String {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_name,height"])
        .args(["-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn saves_the_chosen_format() {
    let folder = tempfile::tempdir().unwrap();
    let cases = [
        (video(Container::Mp4, 400), "h264,360 aac"),
        (video(Container::Mkv, 1080), "h264,720 aac"),
        (Format::Audio(AudioFormat::Mp3), "mp3"),
        (Format::Audio(AudioFormat::Aac), "aac"),
        (Format::Audio(AudioFormat::Opus), "opus"),
    ];
    for (format, expected) in cases {
        let outcome = save("/video.html", format, folder.path());
        let Outcome::Done(report) = outcome else {
            panic!("{format:?}: {outcome:?}");
        };
        let path = &report.outputs[0].path;
        assert_eq!(streams(path), expected, "{format:?}");
        assert_eq!(path.extension().unwrap(), format.extension());
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("Lagu é_tes_ 100% _ok_"), "{name}");
    }
    assert_eq!(names(folder.path()).len(), cases.len());

    let outcome = save("/video.html", video(Container::Webm, 720), folder.path());
    assert!(matches!(
        outcome,
        Outcome::Failed(Error::Download(DownloadError::FormatUnavailable))
    ));
    assert_eq!(names(folder.path()).len(), cases.len());
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn saves_a_video_from_a_playlist() {
    let folder = tempfile::tempdir().unwrap();
    let outcome = save("/list.html", Format::default(), folder.path());
    assert!(matches!(
        outcome,
        Outcome::Failed(Error::Download(DownloadError::Playlist))
    ));

    let Found::Playlist(playlist) = look("/list.html").unwrap() else {
        panic!("not a playlist");
    };
    let source: Source = playlist.entries[1].source.clone();
    let format = video(Container::Mp4, 360);
    let (outcome, _) = download(Download { source, format }, folder.path(), 101);
    let Outcome::Done(report) = outcome else {
        panic!("{outcome:?}");
    };
    // The first video of the page has only 720.
    assert_eq!(streams(&report.outputs[0].path), "h264,360 aac");
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn continues_after_a_stop() {
    let folder = tempfile::tempdir().unwrap();
    let task = Download {
        source: url("/slow/clip.mp4").into(),
        format: Format::default(),
    };
    let (outcome, events) = download(task.clone(), folder.path(), 40);
    assert!(matches!(outcome, Outcome::Cancelled), "{outcome:?}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, EventKind::Speed(1..)))
    );
    let left = names(folder.path());
    assert_eq!(left.len(), 1);
    assert!(left[0].starts_with(".ciut-download-"));

    let (outcome, events) = download(task, folder.path(), 101);
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    let first = events.iter().find_map(|event| match event {
        EventKind::Progress(percent) => Some(*percent),
        _ => None,
    });
    assert!(first.unwrap() >= 30, "started again at {first:?}");
    assert_eq!(names(folder.path()), ["clip.mp4"]);
    assert_eq!(streams(&folder.path().join("clip.mp4")), "h264,720 aac");
}
