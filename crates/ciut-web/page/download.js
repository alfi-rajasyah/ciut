import { $, errorText, formatSize, make, request, text } from "./common.js";

const VIDEO = ["mp4", "webm", "mkv"];
const AUDIO = ["mp3", "m4a", "opus"];
/** For playlists. The site tells the real ones only for a single video. */
const COMMON = {
  qualities: VIDEO.flatMap((format) => [2160, 1440, 1080, 720, 480, 360].map((resolution) => ({ format, resolution }))),
  subtitles: [{ language: "en" }, { language: "id" }],
  has_thumbnail: true,
};

/** Creates the jobs. */
let submit;
let found;
let lookUp;
let problem;
let selected = new Set();
/** The choices stay for the next address, except those that depend on the video. */
const form = { format: "mp4", resolution: "", subtitles: "", placement: "separate", thumbnail: "", compress: "" };

export function setUpDownloads(submitJobs) {
  submit = submitJobs;
  $("download").hidden = false;
  $("address-form").onsubmit = ask;
  $("address").oninput = () => showProblem();
  $("download-form").onsubmit = start;
  $("download-back").onclick = () => {
    close();
    $("address").focus();
  };
}

async function ask(event) {
  event.preventDefault();
  if (lookUp) return lookUp.abort();
  lookUp = new AbortController();
  showProblem();
  renderDownload();
  try {
    found = await request("POST", "/api/look-up", { url: $("address").value }, lookUp.signal);
    selected = new Set(found.videos.keys());
    // These depend on the video.
    form.resolution = form.subtitles = "";
  } catch (error) {
    if (error.name !== "AbortError") showProblem(error);
  }
  lookUp = undefined;
  renderDownload();
  if (found) $("download-title").focus();
}

async function start(event) {
  event.preventDefault();
  const isVideo = VIDEO.includes(form.format);
  const downloads = found.videos
    .filter((_, index) => selected.has(index))
    .map(({ title, source }) => ({
      title,
      source,
      format: form.format,
      resolution: isVideo && form.resolution ? Number(form.resolution) : null,
      subtitles: (isVideo && form.subtitles) || null,
      embed_subtitles: form.placement === "embedded",
      thumbnail: form.thumbnail || null,
      compress: form.compress || null,
    }));
  if (!downloads.length) return;
  close();
  $("address").value = "";
  await submit("/api/downloads", downloads).catch(showProblem);
}

function close() {
  found = undefined;
  renderDownload();
}

function showProblem(error) {
  problem = error;
  $("download-problem").textContent = error ? errorText(error) : "";
}

export function renderDownload() {
  if ($("download").hidden) return;
  showProblem(problem);
  $("address-form").hidden = Boolean(found);
  $("address").readOnly = Boolean(lookUp);
  $("look-up").textContent = lookUp ? text.cancel : text.lookUp;
  $("looking-up").textContent = lookUp ? text.lookingUp : "";
  $("download-form").hidden = !found;
  if (!found) return;

  $("download-title").textContent = found.title;
  const seconds = found.details && found.videos[0].seconds;
  $("download-duration").textContent = seconds ? formatTime(seconds) : "";
  renderVideos();
  renderFields();
}

function renderVideos() {
  $("pick").hidden = Boolean(found.details);
  if (found.details) return updateStart();
  const all = $("pick-all");
  const boxes = found.videos.map((video, index) =>
    make("input", {
      type: "checkbox",
      checked: selected.has(index),
      onchange: ({ target }) => {
        if (target.checked) selected.add(index);
        else selected.delete(index);
        updateAll();
      },
    }),
  );
  function updateAll() {
    all.checked = selected.size === boxes.length;
    all.indeterminate = selected.size > 0 && !all.checked;
    updateStart();
  }
  all.onchange = () => {
    selected = new Set(all.checked ? boxes.keys() : []);
    for (const box of boxes) box.checked = all.checked;
    updateAll();
  };
  const rows = found.videos.map(({ title, seconds }, index) => {
    const label = make("label", { className: "check" }, boxes[index], make("span", { className: "name" }, title));
    return make("li", {}, label, make("span", { className: "size" }, seconds ? formatTime(seconds) : ""));
  });
  $("videos").replaceChildren(...rows);
  updateAll();
}

function updateStart() {
  $("download-start").disabled = !selected.size;
  $("download-start").textContent = found.details ? text.download : text.downloadVideos(selected.size);
}

/** Draws only the fields that apply to the current choices. */
function renderFields() {
  const details = found.details ?? COMMON;
  const { qualities } = details;
  // Without information, WebM is the only one that a site may not have.
  const has = (format) =>
    qualities.length ? qualities.some((quality) => quality.format === format) : format !== "webm";
  const formats = [
    ...VIDEO.filter(has).map((format) => [format, `${text.video}, ${format.toUpperCase()}`]),
    ...AUDIO.map((format) => [format, `${text.audioOnly}, ${format === "m4a" ? "AAC" : format.toUpperCase()}`]),
  ];
  const isVideo = () => VIDEO.includes(form.format);
  const no = ["", text.no];
  const places = [["separate", text.separate], ["embedded", text.embedded]];

  const fields = [select("format", formats)];
  if (isVideo()) {
    const own = qualities.filter((quality) => quality.format === form.format);
    const resolutions = own.map(({ resolution, bytes }) => {
      const name = found.details ? `${resolution}p` : text.upTo(`${resolution}p`);
      return [String(resolution), bytes ? `${name}, ${text.about(formatSize(bytes))}` : name];
    });
    const best = ["", text.best];
    fields.push(select("resolution", found.details && own.length ? resolutions : [best, ...resolutions]));
    if (details.subtitles.length) {
      const languages = details.subtitles.map(({ language, automatic }) => [
        language,
        automatic ? `${language} (${text.automatic})` : language,
      ]);
      fields.push(select("subtitles", [no, ...languages]));
      if (form.subtitles) fields.push(select("placement", places));
    }
  }
  if (details.has_thumbnail) {
    fields.push(select("thumbnail", [no, ...places.slice(0, form.format === "webm" ? 1 : 2)]));
  } else {
    form.thumbnail = "";
  }
  const presets = Object.entries(text.choices.preset).map(([name, [title]]) => [name, title]);
  fields.push(select("compress", [no, ...presets]));

  const focused = document.activeElement?.id;
  $("download-fields").replaceChildren(...fields);
  if (focused?.startsWith("download-")) $(focused)?.focus();
}

/** Falls back to the first choice if the current one is not possible. */
function select(name, choices) {
  if (!choices.some(([value]) => value === form[name])) form[name] = choices[0][0];
  const options = choices.map(([value, title]) => make("option", { value, selected: value === form[name] }, title));
  const control = make(
    "select",
    {
      id: `download-${name}`,
      onchange: () => {
        form[name] = control.value;
        renderFields();
      },
    },
    ...options,
  );
  return make("label", { className: "field" }, make("span", {}, text.downloadFields[name]), control);
}

function formatTime(seconds) {
  const two = (number) => String(number).padStart(2, "0");
  const [hours, minutes] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60];
  return hours ? `${hours}:${two(minutes)}:${two(seconds % 60)}` : `${minutes}:${two(seconds % 60)}`;
}
