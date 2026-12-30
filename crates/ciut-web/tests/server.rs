//! Talks to a real server over HTTP.

use std::{
    io::{Cursor, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::PathBuf,
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ciut_core::{Language, Log, Preset, WebConfig};
use ciut_web::{Options, Server, Stop};
use image::ImageFormat;
use serde_json::{Value, json};
use ureq::{Agent, Body, http::Response};

struct Client {
    agent: Agent,
    address: SocketAddr,
    token: String,
    stop: Stop,
    server: Option<JoinHandle<()>>,
}

impl Client {
    fn start(change: impl FnOnce(&mut WebConfig)) -> Self {
        Self::with_downloads(change, false)
    }

    fn with_downloads(change: impl FnOnce(&mut WebConfig), allow_download: bool) -> Self {
        let mut limits = WebConfig::default();
        change(&mut limits);
        let options = Options {
            address: (Ipv4Addr::LOCALHOST, 0).into(),
            hosts: Vec::new(),
            limits,
            preset: Preset::Balanced,
            language: Language::English,
            allow_download,
        };
        let server = Server::bind(options, Arc::new(Log::disabled())).unwrap();
        let url = server.url();
        let (address, token) = url
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once("/?token="))
            .unwrap();
        let stop = Stop::default();
        let stopped = stop.clone();
        Self {
            agent: Agent::config_builder()
                .http_status_as_error(false)
                .max_redirects(0)
                .build()
                .into(),
            address: address.parse().unwrap(),
            token: token.to_owned(),
            stop,
            server: Some(thread::spawn(move || server.run(&stopped).unwrap())),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    fn cookie(&self) -> String {
        format!("other=1; ciut-{}={}", self.address.port(), self.token)
    }

    fn get(&self, path: &str) -> Response<Body> {
        let request = self.agent.get(self.url(path));
        request.header("cookie", self.cookie()).call().unwrap()
    }

    fn post(&self, path: &str, body: &[u8]) -> (u16, Value) {
        let mut response = self
            .agent
            .post(self.url(path))
            .header("cookie", self.cookie())
            .header("content-type", "application/json")
            .send(body)
            .unwrap();
        let text = response.body_mut().read_to_string().unwrap();
        let value = serde_json::from_str(&text).unwrap_or_default();
        (response.status().as_u16(), value)
    }

    fn delete(&self, path: &str) -> u16 {
        let request = self.agent.delete(self.url(path));
        let response = request.header("cookie", self.cookie()).call().unwrap();
        response.status().as_u16()
    }

    fn upload(&self, name: &str, data: &[u8]) -> u64 {
        let (status, answer) = self.post(&format!("/api/files?name={name}"), data);
        assert_eq!(status, 200, "{answer}");
        answer["id"].as_u64().unwrap()
    }

    fn run(&self, file: u64, options: Value) -> (u16, Value) {
        let mut job = options;
        job["files"] = json!([file]);
        self.post("/api/jobs", job.to_string().as_bytes())
    }

    /// The first event has the complete state.
    fn state(&self) -> Value {
        let mut events = self.get("/api/events").into_body().into_reader();
        let mut text = Vec::new();
        let mut buffer = [0; 4096];
        while !text.ends_with(b"\n\n") {
            let length = events.read(&mut buffer).unwrap();
            assert!(length > 0);
            text.extend_from_slice(&buffer[..length]);
        }
        let text = String::from_utf8(text).unwrap();
        serde_json::from_str(text.trim().strip_prefix("data: ").unwrap()).unwrap()
    }

    fn wait_for(&self, what: impl Fn(&Value) -> bool) -> Value {
        let started = Instant::now();
        loop {
            let state = self.state();
            if what(&state) {
                return state;
            }
            assert!(started.elapsed() < Duration::from_secs(60), "{state}");
        }
    }

    fn wait_until_finished(&self) -> Value {
        self.wait_for(|state| {
            let jobs = state["jobs"].as_array().unwrap();
            jobs.iter()
                .all(|job| job["status"] != "waiting" && job["status"] != "running")
        })
    }

    /// The temporary folder of this server, found by a file that only this test sent.
    fn folder(&self, bytes: u64) -> PathBuf {
        std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("ciut-web-"))
            .map(|entry| entry.path())
            .find(|folder| {
                std::fs::metadata(folder.join("file-1/input.jpg"))
                    .is_ok_and(|file| file.len() == bytes)
            })
            .unwrap()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop.stop();
        let result = self.server.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

/// A picture with much detail, so it can become smaller but takes some time.
fn photo(side: u32, format: ImageFormat) -> Vec<u8> {
    let picture = image::RgbImage::from_fn(side, side, |x, y| {
        image::Rgb([
            (x * 7 % 251) as u8,
            (y * 5 % 241) as u8,
            (x * y % 239) as u8,
        ])
    });
    let mut data = Cursor::new(Vec::new());
    picture.write_to(&mut data, format).unwrap();
    data.into_inner()
}

fn max() -> Value {
    json!({ "action": "compress", "preset": "max" })
}

#[test]
fn needs_the_token_for_everything() {
    let client = Client::start(|_| {});
    for path in [
        "/",
        "/app.js",
        "/api/events",
        "/api/results.zip",
        "/nothing",
    ] {
        let response = client.agent.get(client.url(path)).call().unwrap();
        assert_eq!(response.status(), 401, "{path}");
    }
    let wrong = client.agent.get(client.url("/?token=1234")).call().unwrap();
    assert_eq!(wrong.status(), 401);
    let upload = client.agent.post(client.url("/api/files?name=a.jpg"));
    assert_eq!(upload.send("data").unwrap().status(), 401);

    // The address from the terminal sets the cookie, and so does the form.
    let link = client.url(&format!("/?token={}", client.token));
    let form = [("token", client.token.as_str())];
    for response in [
        client.agent.get(link).call().unwrap(),
        client
            .agent
            .post(client.url("/login"))
            .send_form(form)
            .unwrap(),
    ] {
        assert_eq!(response.status(), 303);
        assert_eq!(response.headers()["location"], "/");
        let cookie = response.headers()["set-cookie"].to_str().unwrap();
        assert!(client.cookie().contains(cookie.split(';').next().unwrap()));
        assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    }
    let page = client.get("/");
    assert_eq!(page.status(), 200);
    assert!(page.headers().contains_key("content-security-policy"));
}

#[test]
fn refuses_other_web_pages() {
    let client = Client::start(|_| {});
    let status = |name: &str, value: &str| {
        let request = client.agent.get(client.url("/"));
        let request = request.header("cookie", client.cookie());
        request.header(name, value).call().unwrap().status()
    };
    assert_eq!(status("host", "example.com"), 403);
    assert_eq!(status("origin", "https://example.com"), 403);
    assert_eq!(status("origin", "http://127.0.0.1:1"), 403);
    assert_eq!(status("origin", &client.url("")), 200);
}

#[test]
fn compresses_and_downloads() {
    let client = Client::start(|_| {});
    let data = photo(300, ImageFormat::Jpeg);
    let first = client.upload("../../My%20photo.JPG", &data);
    let second = client.upload("C%3A%5Cphotos%5Cmy%20photo.jpg", &data);
    let broken = client.upload("broken.jpg", b"not a picture");
    let state = client.state();
    assert_eq!(state["files"][0]["name"], "My photo.jpg");
    assert_eq!(state["files"][1]["name"], "my photo.jpg");
    assert_eq!(
        state["files"][0]["actions"],
        json!([
            "compress",
            "compress-to-size",
            "resize",
            "convert-image",
            "rotate",
            "crop",
            "remove-metadata",
            "to-pdf"
        ])
    );

    for file in [first, second, broken] {
        assert_eq!(client.run(file, max()).0, 200);
    }
    let state = client.wait_until_finished();
    let jobs = state["jobs"].as_array().unwrap();
    assert_eq!(jobs[0]["status"], "done", "{state}");
    assert_eq!(jobs[0]["input_bytes"], data.len());
    assert_eq!(jobs[2]["status"], "failed");
    assert_eq!(jobs[2]["error"]["code"], "unsupported");

    let path = format!("/api/jobs/{}/results/0", jobs[0]["id"]);
    let mut response = client.get(&path);
    let headers = response.headers();
    assert_eq!(
        headers["content-disposition"],
        "attachment; filename=\"My photo-compressed.jpg\"; \
         filename*=UTF-8''My%20photo-compressed.jpg"
    );
    let result = response.body_mut().read_to_vec().unwrap();
    assert_eq!(result.len(), jobs[0]["results"][0]["bytes"]);
    assert!(result.len() < data.len() && image::load_from_memory(&result).is_ok());

    let archive = client.get("/api/results.zip").body_mut().read_to_vec();
    let mut archive = zip::ZipArchive::new(Cursor::new(archive.unwrap())).unwrap();
    let names: Vec<String> = archive
        .file_names()
        .map(|name| name.unwrap().into_owned())
        .collect();
    assert_eq!(
        names,
        ["My photo-compressed.jpg", "my photo-compressed-2.jpg"]
    );
    let mut stored = Vec::new();
    archive
        .by_index(0)
        .unwrap()
        .read_to_end(&mut stored)
        .unwrap();
    assert_eq!(stored, result);

    assert_eq!(client.delete(&format!("/api/jobs/{}", jobs[0]["id"])), 204);
    assert_eq!(client.get(&path).status(), 404);
    assert_eq!(client.delete(&format!("/api/files/{first}")), 204);
    assert_eq!(client.delete(&format!("/api/files/{first}")), 404);
}

#[test]
fn checks_the_options() {
    let client = Client::start(|_| {});
    let file = client.upload("a.png", &photo(50, ImageFormat::Png));
    let code = |options| client.run(file, options).1["code"].clone();
    for (options, expected) in [
        (
            json!({ "action": "compress", "preset": "tiny" }),
            "invalid_options",
        ),
        (
            json!({ "action": "compress-to-size", "size": "big", "keep_smallest": false }),
            "invalid_size",
        ),
        (
            json!({ "action": "resize", "new_size": "" }),
            "invalid_new_size",
        ),
        (json!({ "action": "crop", "part": "round" }), "invalid_crop"),
        (
            json!({ "action": "trim", "start": "a", "end": "", "fast": true }),
            "invalid_time",
        ),
        (
            json!({ "action": "trim", "start": "", "end": "", "fast": true }),
            "no_range",
        ),
        (
            json!({ "action": "trim", "start": "2", "end": "1", "fast": true }),
            "end_before_start",
        ),
        // The right values, but for another type of file.
        (
            json!({ "action": "trim", "start": "1", "end": "2", "fast": true }),
            "unsupported",
        ),
    ] {
        assert_eq!(code(options), expected);
    }
    assert_eq!(client.run(file, json!({ "action": "explode" })).0, 422);
    assert_eq!(client.run(99, max()).0, 404);
    assert_eq!(
        client.run(file, json!({ "action": "compress-lossless" })).0,
        200
    );
}

#[test]
fn limits_uploads() {
    let client = Client::start(|limits| {
        limits.max_upload = 1000;
        limits.max_storage = 1500;
    });
    let code = |name: &str, size: usize| {
        let (_, answer) = client.post(&format!("/api/files?name={name}"), &vec![1; size]);
        answer["code"].clone()
    };
    assert_eq!(code("a.jpg", 1001), "too_large");
    assert_eq!(code("a.exe", 10), "unsupported");
    assert_eq!(code("jpg", 10), "unsupported");
    assert_eq!(code("a.jpg", 0), "empty");
    let file = client.upload("a.jpg", &[1; 1000]);
    assert_eq!(code("b.jpg", 501), "storage_full");
    assert_eq!(client.state()["free"], 500);
    assert_eq!(client.delete(&format!("/api/files/{file}")), 204);
    client.upload("b.jpg", &[1; 501]);
}

/// Sends the start of a request without `Content-Length`, so the server must count itself.
fn start_upload(client: &Client, bytes: usize) -> TcpStream {
    let mut stream = TcpStream::connect(client.address).unwrap();
    write!(
        stream,
        "POST /api/files?name=a.jpg HTTP/1.1\r\nHost: {}\r\nCookie: {}\r\n\
         Transfer-Encoding: chunked\r\n\r\n{bytes:x}\r\n",
        client.address,
        client.cookie()
    )
    .unwrap();
    stream.write_all(&vec![1; bytes]).unwrap();
    stream.write_all(b"\r\n").unwrap();
    stream
}

#[test]
fn counts_uploads_without_a_length_and_forgets_interrupted_ones() {
    let client = Client::start(|limits| {
        limits.max_upload = 1000;
        limits.max_storage = 1500;
    });
    let mut answer = String::new();
    start_upload(&client, 1001)
        .read_to_string(&mut answer)
        .unwrap();
    assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");

    let upload = start_upload(&client, 900);
    client.wait_for(|state| state["free"] == 600);
    drop(upload);
    client.wait_for(|state| state["free"] == 1500);
}

#[test]
fn limits_the_queue_and_cancels() {
    let client = Client::start(|limits| {
        limits.jobs = std::num::NonZeroUsize::MIN;
        limits.queue = 1;
    });
    let file = client.upload("a.png", &photo(1500, ImageFormat::Png));
    let running = client.run(file, max()).1["id"].clone();
    client.wait_for(|state| state["jobs"][0]["status"] == "running");
    let waiting = client.run(file, max()).1["id"].clone();
    let (status, answer) = client.run(file, max());
    assert_eq!((status, &answer["code"]), (429, &json!("queue_full")));
    assert_eq!(client.delete(&format!("/api/files/{file}")), 409);
    assert_eq!(client.delete(&format!("/api/jobs/{running}")), 409);

    for job in [waiting, running] {
        assert_eq!(client.post(&format!("/api/jobs/{job}/cancel"), b"").0, 204);
    }
    let state = client.wait_until_finished();
    assert_eq!(state["jobs"][0]["status"], "cancelled");
    assert_eq!(state["jobs"][1]["status"], "cancelled");
    assert_eq!(client.delete(&format!("/api/files/{file}")), 204);
}

#[test]
fn deletes_everything_when_it_stops() {
    let client = Client::start(|_| {});
    // A size that no other test uses.
    let mut data = photo(400, ImageFormat::Jpeg);
    data.push(0);
    let file = client.upload("a.jpg", &data);
    client.run(file, max());
    let folder = client.folder(data.len() as u64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    // An open page must not keep the server alive.
    let events = client.get("/api/events");
    drop(client);
    drop(events);
    assert!(!folder.exists());
}

#[test]
fn edits_images() {
    let client = Client::start(|_| {});
    let file = client.upload("a.png", &photo(100, ImageFormat::Png));
    for (options, name, size) in [
        (
            json!({ "action": "resize", "new_size": "50 x 20" }),
            "a-resized.png",
            (50, 20),
        ),
        (
            json!({ "action": "crop", "part": "2:1" }),
            "a-cropped.png",
            (100, 50),
        ),
        (
            json!({ "action": "convert-image", "format": "jpg" }),
            "a.jpg",
            (100, 100),
        ),
        (
            json!({ "action": "rotate", "degrees": "270" }),
            "a-rotated.png",
            (100, 100),
        ),
        (
            json!({ "action": "remove-metadata" }),
            "a-no-metadata.png",
            (100, 100),
        ),
    ] {
        let (status, answer) = client.run(file, options);
        assert_eq!(status, 200, "{answer}");
        let state = client.wait_until_finished();
        let job = state["jobs"].as_array().unwrap().last().unwrap();
        assert_eq!(job["results"][0]["name"], name, "{state}");
        let result = client.get(&format!("/api/jobs/{}/results/0", job["id"]));
        let result = result.into_body().read_to_vec().unwrap();
        let picture = image::load_from_memory(&result).unwrap();
        assert_eq!((picture.width(), picture.height()), size);
    }
}

fn new_download(change: Value) -> Vec<u8> {
    let mut download = json!({
        "title": "Clip",
        "source": { "url": "http://127.0.0.1:1/clip", "item": null },
        "format": "mp4",
    });
    let values = download.as_object_mut().unwrap();
    values.extend(change.as_object().unwrap().clone());
    download.to_string().into_bytes()
}

#[test]
fn downloads_are_off_by_default() {
    let client = Client::start(|_| {});
    assert_eq!(client.state()["downloads"], false);
    let address = br#"{ "url": "https://example.com/" }"#;
    for answer in [
        client.post("/api/look-up", address),
        client.post("/api/downloads", &new_download(json!({}))),
    ] {
        assert_eq!(
            (answer.0, &answer.1["code"]),
            (403, &json!("downloads_off"))
        );
    }
}

#[test]
fn checks_the_options_of_a_download() {
    let client = Client::with_downloads(|_| {}, true);
    assert_eq!(client.state()["downloads"], true);
    let (_, answer) = client.post("/api/look-up", br#"{ "url": "file:///etc/passwd" }"#);
    assert_eq!(answer["code"], "download_invalid_url");
    for (change, code) in [
        (json!({ "source": { "url": "x" } }), "download_invalid_url"),
        (json!({ "format": "exe" }), "invalid_options"),
        (json!({ "subtitles": "../en" }), "invalid_options"),
        (json!({ "compress": "tiny" }), "invalid_options"),
        (
            json!({ "format": "webm", "thumbnail": "embedded" }),
            "invalid_options",
        ),
    ] {
        let (_, answer) = client.post("/api/downloads", &new_download(change));
        assert_eq!(answer["code"], code);
    }
}

#[test]
#[ignore = "needs yt-dlp and FFmpeg"]
fn downloads_stay_away_from_this_computer() {
    let client = Client::with_downloads(|_| {}, true);
    // The page itself is a good target, because it listens there.
    let address = json!({ "url": client.url("/") }).to_string();
    let (_, answer) = client.post("/api/look-up", address.as_bytes());
    assert_eq!(answer["code"], "download_not_public", "{answer}");
    let download = new_download(json!({ "source": { "url": client.url("/") } }));
    assert_eq!(client.post("/api/downloads", &download).0, 200);
    let state = client.wait_until_finished();
    let job = &state["jobs"][0];
    assert_eq!(job["name"], "Clip");
    assert_eq!(job["error"]["code"], "download_not_public", "{state}");
}

/// A PDF with empty pages. The width tells the pages apart.
fn document(pages: usize) -> Vec<u8> {
    let kids: String = (0..pages)
        .map(|page| format!("{} 0 R ", page + 3))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
    ];
    objects.extend((1..=pages).map(|page| {
        let width = 100 + page;
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} 100] >>")
    }));
    let mut text = String::from("%PDF-1.4\n");
    let mut offsets = String::new();
    for (index, object) in objects.iter().enumerate() {
        offsets += &format!("{:010} 00000 n \n", text.len());
        text += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let (start, size) = (text.len(), objects.len() + 1);
    text += &format!(
        "xref\n0 {size}\n0000000000 65535 f \n{offsets}trailer\n\
         << /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    );
    text.into_bytes()
}

#[test]
fn edits_documents() {
    let client = Client::start(|_| {});
    let first = client.upload("a.pdf", &document(3));
    let second = client.upload("b.pdf", &document(2));
    let run = |files: &[u64], mut options: Value| {
        options["files"] = json!(files);
        let (status, answer) = client.post("/api/jobs", options.to_string().as_bytes());
        if status != 200 {
            return answer["code"].clone();
        }
        let state = client.wait_until_finished();
        let job = state["jobs"].as_array().unwrap().last().unwrap().clone();
        match job["status"].as_str() {
            Some("failed") => job["error"]["code"].clone(),
            _ => job["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| file["name"].clone())
                .collect(),
        }
    };
    let merge = json!({ "action": "merge-pdf" });
    assert_eq!(
        run(&[second, first], merge.clone()),
        json!(["b-merged.pdf"])
    );
    assert_eq!(run(&[first], merge), "invalid_options");
    let split = |by, value| json!({ "action": "split-pdf", "by": by, "value": value });
    assert_eq!(run(&[first], split("every", "0")), "invalid_page_count");
    assert_eq!(run(&[first], split("ranges", "x")), "invalid_pages");
    let names = run(&[first], split("every", "2"));
    assert_eq!(names.as_array().unwrap().len(), 2, "{names}");
    let job = client.state()["jobs"].as_array().unwrap().last().unwrap()["id"].clone();
    let mut archive = client.get(&format!("/api/jobs/{job}/results.zip"));
    assert!(
        archive.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment; filename=\"a.zip\"")
    );
    let archive = archive.body_mut().read_to_vec().unwrap();
    assert_eq!(zip::ZipArchive::new(Cursor::new(archive)).unwrap().len(), 2);
    for options in [
        json!({ "action": "keep-pages", "pages": "3,1" }),
        json!({ "action": "delete-pages", "pages": "2" }),
        json!({ "action": "rotate-pages", "rotate_pages": "", "degrees": "90" }),
    ] {
        assert_eq!(run(&[first], options), json!(["a-edited.pdf"]));
    }
    let images = |pages| json!({ "action": "to-images", "image_pages": pages, "format": "png", "dpi": "72" });
    let names = run(&[first], images(""));
    assert_eq!(
        names,
        json!(["a-page-1.png", "a-page-2.png", "a-page-3.png"])
    );
    assert_eq!(run(&[first], images("2")), json!(["a-page-2.png"]));
    let photo = client.upload("c.jpg", &photo(50, ImageFormat::Jpeg));
    let to_pdf = json!({ "action": "to-pdf", "paper": "a4", "orientation": "auto", "margin": "5" });
    let names = run(&[photo, photo], to_pdf.clone());
    assert_eq!(names.as_array().unwrap().len(), 1, "{names}");
    assert_eq!(run(&[photo, first], to_pdf), "invalid_options");
    // Two files need two jobs, unless the action joins them.
    let options = json!({ "action": "delete-pages", "pages": "2" });
    assert_eq!(run(&[first, second], options), "invalid_options");
}

#[test]
fn protects_documents() {
    let client = Client::start(|_| {});
    let file = client.upload("a.pdf", &document(1));
    let actions = client.state()["files"][0]["actions"].to_string();
    assert!(actions.contains("lock-pdf") && !actions.contains("unlock-pdf"));
    let lock = |password| {
        json!({ "action": "lock-pdf", "new_password": password, "allow_print": true,
            "allow_copy": false })
    };
    assert_eq!(client.run(file, lock("")).1["code"], "no_password");
    assert_eq!(client.run(file, lock("secret")).0, 200);
    let state = client.wait_until_finished();
    assert!(!state.to_string().contains("secret"));
    let result = client.get(&format!("/api/jobs/{}/results/0", state["jobs"][0]["id"]));
    let locked = client.upload("b.pdf", &result.into_body().read_to_vec().unwrap());
    let state = client.state();
    assert_eq!(state["files"][1]["locked"], true);
    assert!(
        state["files"][1]["actions"]
            .to_string()
            .contains("unlock-pdf")
    );

    let unlock = |password: Value| json!({ "action": "unlock-pdf", "password": password });
    assert_eq!(
        client.run(locked, unlock("".into())).1["code"],
        "no_password"
    );
    for (password, code) in [("wrong", json!("wrong_password")), ("secret", Value::Null)] {
        assert_eq!(client.run(locked, unlock(password.into())).0, 200);
        let state = client.wait_until_finished();
        let job = state["jobs"].as_array().unwrap().last().unwrap();
        assert_eq!(job["error"]["code"], code, "{state}");
    }
    let clean = json!({ "action": "remove-metadata", "password": "secret" });
    assert_eq!(client.run(locked, clean).0, 200);
    let state = client.wait_until_finished();
    assert_eq!(
        state["jobs"].as_array().unwrap().last().unwrap()["status"],
        "done"
    );
}
