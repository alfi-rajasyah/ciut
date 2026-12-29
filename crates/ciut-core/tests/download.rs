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
    CancelToken, Context, Destination, Error, EventKind, Job, Outcome, OutputFile, Queue, Task,
    download::{
        AudioFormat, Container, Download, DownloadError, DownloadUrl, Format, Found, Placement,
        Source, Subtitles, inspect, inspect_public,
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
    run(
        download.job(Destination::Folder(folder.into())).unwrap(),
        stop_at,
    )
}

fn run(job: Job, stop_at: u8) -> (Outcome, Vec<EventKind>) {
    let (sender, receiver) = channel();
    let queue = Queue::new(NonZeroUsize::MIN, move |event| {
        let _ = sender.send(event);
    });
    queue.submit(job);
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
    download(Download::new(url(path), format), folder, 101).0
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Codecs and heights, such as `h264,360 aac`.
fn streams(path: &Path) -> String {
    let output = Command::new("ffmpeg").arg("-i").arg(path).output().unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    let word = |line: &str, kind: &str| {
        let rest = line.split_once(kind)?.1;
        rest.split([' ', ',']).next().map(str::to_owned)
    };
    let mut streams = Vec::new();
    for line in text.lines().filter(|line| line.contains("Stream #")) {
        if let Some(codec) = word(line, "Video: ") {
            let height = ["720", "360"]
                .into_iter()
                .find(|height| line.contains(&format!("x{height}")));
            streams.push(format!("{codec},{}", height.unwrap_or("?")));
        } else if let Some(codec) = word(line, "Audio: ").or_else(|| word(line, "Subtitle: ")) {
            streams.push(codec);
        }
    }
    streams.join(" ")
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
    let (outcome, _) = download(Download::new(source, format), folder.path(), 101);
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
    let task = Download::new(url("/slow/clip.mp4"), Format::default());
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

fn with_extras(placement: Placement, languages: &[&str]) -> Download {
    let mut download = Download::new(url("/video.html"), video(Container::Mp4, 360));
    download.subtitles = Some(Subtitles {
        languages: languages.iter().map(|&text| text.into()).collect(),
        placement,
    });
    download.thumbnail = Some(placement);
    download
}

fn warnings(events: &[EventKind]) -> Vec<&str> {
    let warnings = events.iter().filter_map(|event| match event {
        EventKind::Warning(text) => Some(text.as_str()),
        _ => None,
    });
    warnings.collect()
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn saves_subtitles_and_a_thumbnail() {
    let folder = tempfile::tempdir().unwrap();
    let task = with_extras(Placement::Separate, &["en", "xx"]);
    let (outcome, events) = download(task, folder.path(), 101);
    let Outcome::Done(report) = outcome else {
        panic!("{outcome:?}");
    };
    let names: Vec<_> = report
        .outputs
        .iter()
        .map(|output| output.path.file_name().unwrap().to_str().unwrap())
        .map(|name| name.split_once("(1)").unwrap().1)
        .collect();
    assert_eq!(names, [".mp4", ".en.srt", ".jpg"]);
    assert_eq!(warnings(&events), ["no subtitles in this language: xx"]);
    let subtitles = fs::read_to_string(&report.outputs[1].path).unwrap();
    assert!(subtitles.contains("00:00:01,000 --> 00:00:03,000"));

    let task = with_extras(Placement::Embedded, &["en"]);
    let (outcome, events) = download(task, folder.path(), 101);
    let Outcome::Done(report) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(report.outputs.len(), 1);
    assert_eq!(warnings(&events), [""; 0]);
    let streams = streams(&report.outputs[0].path);
    assert!(
        streams.starts_with("h264,360 aac mov_text ") && streams.contains("jpeg"),
        "{streams}"
    );
}

/// Keeps the first bytes of the file, or fails.
struct Cut(Option<usize>);

impl Task for Cut {
    fn run(&self, cx: &Context<'_>) -> ciut_core::Result<Vec<OutputFile>> {
        let bytes = fs::read(cx.input()?)?;
        let mut output = cx.create("cut", "mp4")?;
        output.write_all(&bytes[..self.0.unwrap_or(1)])?;
        match self.0 {
            Some(_) => Ok(vec![output]),
            None => Err(Error::Failed("no luck".into())),
        }
    }
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn processes_the_download_in_the_same_job() {
    let folder = tempfile::tempdir().unwrap();
    let run_then = |cut: Option<usize>| {
        let job = Download::new(url("/clip.mp4"), Format::default())
            .job_then(Destination::Folder(folder.path().into()), move |file| {
                Ok(Job::new(Cut(cut), vec![file], Destination::BesideInput).only_if_smaller())
            })
            .unwrap();
        let (outcome, events) = run(job, 101);
        let Outcome::Done(report) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(report.outputs.len(), 1);
        (report.outputs[0].bytes, warnings(&events).join(""))
    };
    assert_eq!(run_then(Some(5)), (5, String::new()));
    assert_eq!(names(folder.path()), ["clip-cut.mp4"]);

    let (bytes, warning) = run_then(None);
    assert!(bytes > 1000);
    assert!(warning.contains("no luck"), "{warning}");
    assert_eq!(names(folder.path()), ["clip-cut.mp4", "clip.mp4"]);
}

#[test]
fn refuses_impossible_options() {
    let site = DownloadUrl::parse("https://example.com/").unwrap();
    let folder = || Destination::Folder("out".into());
    let check = |format, change: fn(&mut Download), destination| {
        let mut download = Download::new(site.clone(), format);
        change(&mut download);
        download.job(destination).map(|_| ())
    };
    let audio = Format::Audio(AudioFormat::Mp3);
    let webm = video(Container::Webm, 720);
    let file = Destination::File("a.mp4".into());
    let english = |download: &mut Download| {
        download.subtitles = Some(Subtitles {
            languages: vec!["en".into()],
            placement: Placement::Embedded,
        });
    };
    let pattern = |download: &mut Download| {
        download.subtitles = Some(Subtitles {
            languages: vec![".*".into()],
            placement: Placement::Separate,
        });
    };
    let embedded = |download: &mut Download| download.thumbnail = Some(Placement::Embedded);
    let separate = |download: &mut Download| download.thumbnail = Some(Placement::Separate);
    assert!(check(webm, english, folder()).is_ok());
    assert!(check(audio, embedded, folder()).is_ok());
    for result in [
        check(audio, english, folder()),
        check(webm, pattern, folder()),
        check(webm, embedded, folder()),
        check(Format::default(), separate, file),
        check(audio, |_| {}, Destination::BesideInput),
    ] {
        assert!(matches!(result, Err(Error::InvalidOptions(_))));
    }
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn converts_and_compresses_the_download() {
    let folder = tempfile::tempdir().unwrap();
    let start = |next: fn(PathBuf) -> ciut_core::Result<Job>| {
        let job = Download::new(url("/video.html"), Format::default())
            .job_then(Destination::Folder(folder.path().into()), next)
            .unwrap();
        let (outcome, events) = run(job, 101);
        let Outcome::Done(report) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(warnings(&events), [""; 0]);
        streams(&report.outputs[0].path)
    };
    let compressed =
        start(|file| ciut_core::compress(file, ciut_core::Preset::Max, Destination::BesideInput));
    assert!(compressed.contains("aac"), "{compressed}");
    let audio = start(|file| {
        let convert = ciut_core::av::ConvertAudio {
            format: ciut_core::av::AudioFormat::Mp3,
            bitrate: None,
        };
        convert.job(file, Destination::BesideInput)
    });
    assert_eq!(audio, "mp3");
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn keeps_public_downloads_out_of_this_computer() {
    let is_refused = |error: &Error| matches!(error, Error::Download(DownloadError::NotPublic));
    let error = inspect_public(&url("/video.html"), &CancelToken::default()).unwrap_err();
    assert!(is_refused(&error), "{error:?}");
    let folder = tempfile::tempdir().unwrap();
    let source = Source::public(url("/video.html"), None);
    let (outcome, _) = download(Download::new(source, Format::default()), folder.path(), 101);
    assert!(
        matches!(&outcome, Outcome::Failed(error) if is_refused(error)),
        "{outcome:?}"
    );
}
