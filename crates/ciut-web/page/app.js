import { $, errorText, formatSize, make, offline, request, setText, text } from "./common.js";
import { renderDownload, setUpDownloads } from "./download.js";

const TIMES = [
  { name: "start", example: "1:30" },
  { name: "end", example: "2:45" },
];
/** The values of each action. The names are those of the server. The first choice is the default. */
const FIELDS = {
  compress: [{ name: "preset", choices: ["light", "balanced", "max"] }],
  "compress-to-size": [
    { name: "size", example: "10 MB" },
    { name: "keep_smallest", choices: [false, true] },
  ],
  "compress-lossless": [],
  "convert-video": [{ name: "format", choices: ["mp4", "mkv", "webm", "mov"] }],
  "save-audio": [{ name: "format", choices: ["mp3", "aac", "opus"] }],
  trim: [...TIMES, { name: "fast", choices: [false, true] }],
  "to-gif": [
    ...TIMES,
    { name: "width", choices: ["480", "320", "640", "800"] },
    { name: "fps", choices: ["12", "8", "15", "24"] },
  ],
  resize: [{ name: "new_size", example: "50%" }],
  "convert-image": [{ name: "format", choices: ["jpg", "png", "webp", "avif"] }],
  rotate: [{ name: "degrees", choices: ["90", "270", "180"] }],
  crop: [{ name: "part", example: "16:9" }],
  "merge-pdf": [],
  "split-pdf": [
    { name: "by", choices: ["every", "ranges"] },
    { name: "value", example: "1" },
  ],
  "keep-pages": [{ name: "pages", example: "1-3,8,10-" }],
  "delete-pages": [{ name: "pages", example: "1-3,8,10-" }],
  "rotate-pages": [
    { name: "rotate_pages", example: "1-3,8" },
    { name: "degrees", choices: ["90", "270", "180"] },
  ],
  "lock-pdf": [
    { name: "new_password", secret: true },
    { name: "repeat", secret: true },
    { name: "allow_print", choices: [true, false] },
    { name: "allow_copy", choices: [true, false] },
  ],
  "unlock-pdf": [],
  "to-images": [
    { name: "image_pages", example: "1-3,8" },
    { name: "format", choices: ["jpg", "png"] },
    { name: "dpi", choices: ["150", "72", "300", "600"] },
  ],
  "to-pdf": [
    { name: "paper", choices: ["a4", "image", "a3", "a5", "letter", "legal"] },
    { name: "orientation", choices: ["auto", "portrait", "landscape"] },
    { name: "margin", choices: ["0", "5", "10", "20"] },
  ],
  "remove-metadata": [],
};
/** All files become one result. */
const JOINS = ["merge-pdf", "to-pdf"];
const PARALLEL_UPLOADS = 2;

/** What the server knows, from its last event. */
let server;
let nextUpload = 1;
/** Files that the server does not have, or not completely. */
let uploads = [];
const unselected = new Set();
/** The files in the order of the page. New ones go to the end. */
let order = [];
const form = { action: "compress", values: {} };
for (const [action, fields] of Object.entries(FIELDS)) {
  form.values[action] = Object.fromEntries(fields.map(({ name, choices }) => [name, choices?.[0] ?? ""]));
}
/** Files whose jobs did not fit in the queue yet. */
let holding = 0;

// Server

const events = new EventSource("/api/events");
events.onmessage = ({ data }) => {
  const isFirst = !server;
  server = JSON.parse(data);
  const ids = server.files.map((file) => file.id);
  order = [...order.filter((id) => ids.includes(id)), ...ids.filter((id) => !order.includes(id))];
  server.files.sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id));
  $("offline").hidden = true;
  if (isFirst) {
    form.values.compress.preset = server.preset;
    if (server.downloads) setUpDownloads(createJobs);
    setLanguage(localStorage.getItem("language") ?? server.language);
  } else {
    render();
  }
};
events.onerror = () => {
  $("offline").hidden = false;
};

// Uploads

function addFiles(files, folders = []) {
  for (const file of files) {
    const error = folders.includes(file.name) ? { code: "folder" } : undefined;
    uploads.push({ id: `upload-${nextUpload++}`, name: file.name, bytes: file.size, file, percent: 0, error });
  }
  sendNext();
  render();
}

function sendNext() {
  const sending = uploads.filter((upload) => upload.request).length;
  const next = uploads.find((upload) => !upload.request && !upload.error);
  if (sending >= PARALLEL_UPLOADS || !next) return;
  // The server checks this too, but it can only answer by closing the connection.
  if (next.bytes > server.max_upload) {
    next.error = { code: "too_large" };
  } else if (next.bytes > server.free) {
    next.error = { code: "storage_full" };
  } else {
    send(next);
  }
  sendNext();
}

/** Uses XMLHttpRequest, because fetch does not report the progress of an upload. */
function send(upload) {
  const xhr = (upload.request = new XMLHttpRequest());
  xhr.open("POST", `/api/files?name=${encodeURIComponent(upload.name)}`);
  xhr.responseType = "json";
  xhr.upload.onprogress = ({ loaded, total }) => {
    upload.percent = Math.floor((loaded * 100) / total);
    render();
  };
  xhr.onloadend = () => {
    upload.request = undefined;
    if (xhr.status === 200) {
      uploads = uploads.filter((other) => other !== upload);
    } else if (uploads.includes(upload)) {
      upload.error = xhr.response ?? offline();
    }
    sendNext();
    render();
  };
  xhr.send(upload.file);
}

function removeFile(file) {
  if (file.file) {
    uploads = uploads.filter((upload) => upload !== file);
    file.request?.abort();
    render();
  } else {
    request("DELETE", `/api/files/${file.id}`).catch(showProblem);
  }
}

$("picker").onchange = ({ target }) => {
  addFiles(target.files);
  // Lets the user choose the same file again.
  target.value = "";
};
let dragDepth = 0;
const dragsFiles = (event) => event.dataTransfer?.types.includes("Files");
addEventListener("dragenter", (event) => {
  if (dragsFiles(event)) document.body.classList.toggle("dragging", ++dragDepth > 0);
});
addEventListener("dragleave", (event) => {
  if (dragsFiles(event)) document.body.classList.toggle("dragging", --dragDepth > 0);
});
addEventListener("dragover", (event) => {
  if (dragsFiles(event)) event.preventDefault();
});
addEventListener("drop", (event) => {
  if (!dragsFiles(event)) return;
  event.preventDefault();
  dragDepth = 0;
  document.body.classList.remove("dragging");
  // A folder looks like a file, but the browser cannot read it.
  const folders = [...event.dataTransfer.items]
    .map((item) => item.webkitGetAsEntry())
    .filter((entry) => entry?.isDirectory)
    .map((entry) => entry.name);
  if (server) addFiles(event.dataTransfer.files, folders);
});

// Jobs

$("form").onsubmit = async (event) => {
  event.preventDefault();
  const files = selectedFiles();
  const action = currentAction();
  if (!files.length || !action) return;
  const { repeat, ...options } = { action, ...form.values[action] };
  if (repeat !== undefined && repeat !== options.new_password) return showProblem({ code: "passwords_differ" });
  if (!$("password").parentElement.hidden) options.password = $("password").value;
  showProblem();
  // The next click must not run the same files again.
  for (const file of files) unselected.add(file.id);
  const ids = files.map((file) => file.id);
  const groups = JOINS.includes(action) ? [ids] : ids.map((id) => [id]);
  const jobs = groups.map((group) => ({ files: group, ...options }));
  const left = [...groups];
  await createJobs("/api/jobs", jobs, () => left.shift()).then(forgetPasswords, (error) => {
    for (const id of left.flat()) unselected.delete(id);
    showProblem(error);
  });
  render();
};

function forgetPasswords() {
  Object.assign(form.values["lock-pdf"], { new_password: "", repeat: "" });
  for (const input of $("form").querySelectorAll("input[type=password]")) input.value = "";
}

/** Creates one job after the other, and waits while the queue is full. */
async function createJobs(path, jobs, onCreated = () => {}) {
  holding += jobs.length;
  let left = jobs.length;
  try {
    for (const job of jobs) {
      await createJob(path, job);
      onCreated();
      holding--;
      left--;
      render();
    }
  } finally {
    // The other jobs would have the same problem.
    holding -= left;
    render();
  }
}

async function createJob(path, job) {
  for (;;) {
    try {
      return await request("POST", path, job);
    } catch (error) {
      if (error.code !== "queue_full") throw error;
      await new Promise((resolve) => setTimeout(resolve, 1000));
    }
  }
}

function showProblem(error) {
  $("problem").textContent = error ? errorText(error) : "";
}

$("clear").onclick = () => {
  for (const job of server.jobs.filter(isFinished)) removeJob(job);
};
/** A job that is already gone needs no message. */
const removeJob = (job) => request("DELETE", `/api/jobs/${job.id}`).catch(() => {});
const cancelJob = (job) => request("POST", `/api/jobs/${job.id}/cancel`).catch(() => {});
/** Only then does the saved size mean something. */
const isCompression = (job) => job.action === "compress";
const isFinished = (job) => job.status !== "waiting" && job.status !== "running";

// Selection and form

const selectedFiles = () => server.files.filter((file) => !unselected.has(file.id));

$("select-all").onchange = ({ target }) => {
  for (const file of server.files) {
    if (target.checked) unselected.delete(file.id);
    else unselected.add(file.id);
  }
  render();
};

function commonActions() {
  const files = selectedFiles();
  if (!files.length) return [];
  return Object.keys(FIELDS)
    .filter((action) => action !== "merge-pdf" || files.length > 1)
    .filter((action) => files.every((file) => file.actions.includes(action)));
}

function currentAction() {
  const actions = commonActions();
  return actions.includes(form.action) ? form.action : actions[0];
}

$("language").onclick = () => {
  const language = document.documentElement.lang === "en" ? "id" : "en";
  localStorage.setItem("language", language);
  setLanguage(language);
};

function setLanguage(language) {
  setText(language);
  document.documentElement.lang = text.language;
  for (const element of document.querySelectorAll("[data-text]")) {
    element.textContent = text[element.dataset.text];
  }
  $("language").textContent = text.other;
  $("language").lang = text.language === "id" ? "en" : "id";
  $("accepted").textContent = text.accepted(formatSize(server.max_upload).replace(".0", ""));
  // These elements keep the texts that they were created with.
  for (const id of ["files", "jobs", "actions"]) $(id).replaceChildren();
  renderDownload();
  render();
}

// Drawing

/** Keeps one child for each item, so focus and animations survive an update. */
function updateList(list, items, create) {
  const old = new Map([...list.children].map((child) => [child.dataset.key, child]));
  items.forEach((item, index) => {
    const key = String(item.id);
    let child = old.get(key);
    if (!child) {
      child = create(item);
      child.dataset.key = key;
    }
    old.delete(key);
    child.update(item);
    if (list.children[index] !== child) list.insertBefore(child, list.children[index] ?? null);
  });
  for (const child of old.values()) child.remove();
}

function render() {
  if (!server) return;
  const files = [...server.files, ...uploads];
  document.body.classList.toggle("empty", !files.length && !server.jobs.length);
  $("work").hidden = !files.length;
  updateList($("files"), files, createFile);
  const selected = selectedFiles().length;
  $("select-all").checked = selected > 0 && selected === server.files.length;
  $("select-all").indeterminate = selected > 0 && selected < server.files.length;
  $("select-all").disabled = !server.files.length;
  renderForm(selected);
  renderJobs();
}

function createFile(first) {
  const box = make("input", { type: "checkbox", ariaLabel: text.select(first.name) });
  const state = make("span", { className: "size" });
  const remove = make("button", { type: "button", className: "quiet", ariaLabel: text.removeName(first.name) }, text.remove);
  const name = make("span", { className: "name" }, first.name);
  const up = make("button", { type: "button", className: "quiet up", ariaLabel: text.moveUpName(first.name) }, text.moveUp);
  up.onclick = () => {
    moveUp(first.id);
    // The browser drops the focus when the row moves.
    if (up.disabled) remove.focus();
    else up.focus();
  };
  const row = make("li", {}, make("label", { className: "check" }, box, name), state, up, remove);
  row.update = (file) => {
    box.disabled = Boolean(file.file);
    box.checked = !file.file && !unselected.has(file.id);
    box.onchange = () => {
      if (box.checked) unselected.delete(file.id);
      else unselected.add(file.id);
      render();
    };
    state.classList.toggle("error", Boolean(file.error));
    state.textContent =
      file.error ? errorText(file.error) : file.file ? text.sending(file.percent) : formatSize(file.bytes);
    up.hidden = Boolean(file.file) || !JOINS.includes(currentAction()) || server.files.length < 2;
    up.disabled = order[0] === file.id;
    remove.disabled = server.jobs.some((job) => job.files.includes(file.id) && !isFinished(job));
    remove.onclick = () => removeFile(file);
  };
  return row;
}

function moveUp(id) {
  const index = order.indexOf(id);
  order.splice(index - 1, 0, ...order.splice(index, 1));
  server.files.sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id));
  render();
}

function renderForm(selected) {
  const actions = commonActions();
  const current = currentAction();
  const isSending = !server.files.length;
  $("no-action").textContent = actions.length || isSending ? "" : selected ? text.noAction : text.selectFirst;
  updateList($("actions"), actions.map((id) => ({ id })), createAction);
  for (const child of $("actions").children) {
    const isCurrent = child.dataset.key === current;
    child.querySelector("input").checked = isCurrent;
    child.querySelector(".fields")?.toggleAttribute("hidden", !isCurrent);
  }
  const isLocked = selectedFiles().some((file) => file.locked);
  $("password").parentElement.hidden = !current || !(isLocked || current === "unlock-pdf");
  $("run").disabled = !current;
  $("run").textContent = current ? text.run[current](selected) : text.runNone;
}

function createAction({ id }) {
  const radio = make("input", { type: "radio", name: "action", value: id });
  radio.onchange = () => {
    form.action = id;
    showProblem();
    render();
  };
  const element = make("div", {}, make("label", { className: "check" }, radio, text.actions[id]));
  if (FIELDS[id].length) {
    const fields = FIELDS[id].map((field) => createField(id, field));
    element.append(make("div", { className: "fields" }, ...fields));
  }
  element.update = () => {};
  return element;
}

function createField(action, { name, choices, example, secret }) {
  const label = text.fields[name];
  const values = form.values[action];
  if (!choices) {
    const input = make("input", {
      type: secret ? "password" : "text",
      placeholder: example ?? "",
      autocomplete: secret ? "new-password" : "off",
      value: values[name],
      oninput: () => {
        values[name] = input.value;
        showProblem();
      },
    });
    const help = text.help[name];
    return make("label", { className: "field" }, make("span", {}, label), input, ...(help ? [make("small", {}, help)] : []));
  }
  const options = choices.map((choice) => {
    const [title, detail] = text.choices[name]?.[choice] ?? [choice.toUpperCase()];
    const radio = make("input", {
      type: "radio",
      name: `${action}-${name}`,
      checked: values[name] === choice,
      onchange: () => (values[name] = choice),
    });
    const description = make("span", {}, title);
    if (detail) description.append(make("small", {}, detail));
    return make("label", { className: "check" }, radio, description);
  });
  // Long descriptions need a line each.
  const className = choices.some((choice) => text.choices[name]?.[choice]?.[1]) ? "field" : "field short";
  return make("fieldset", { className }, make("legend", {}, label), ...options);
}

const outputBytes = (job) => job.results.reduce((sum, result) => sum + result.bytes, 0);

function sizes(before, after) {
  const saved = Math.round(100 - (after * 100) / before);
  return `${formatSize(before)} → ${formatSize(after)}, ${text.saved(saved)}`;
}

function renderJobs() {
  const { jobs } = server;
  $("results").hidden = !jobs.length;
  // The newest job is the one that the user waits for.
  updateList($("jobs"), jobs.toReversed(), createJobRow);

  const finished = jobs.filter(isFinished);
  const done = jobs.filter((job) => job.status === "done");
  const smaller = done.filter(isCompression);
  const parts = [text.summary(finished.length, jobs.length)];
  if (smaller.length > 1) {
    const before = smaller.reduce((sum, job) => sum + job.input_bytes, 0);
    const after = smaller.reduce((sum, job) => sum + outputBytes(job), 0);
    parts.push(sizes(before, after));
  }
  const summary = holding > 1 && finished.length < jobs.length ? text.holding(holding) : parts.join(", ");
  // Changing it only when needed keeps screen readers quiet.
  if ($("summary").textContent !== summary) $("summary").textContent = summary;
  $("download-all").hidden = done.length < 2;
  $("clear").hidden = !finished.length;
}

function createJobRow() {
  const name = make("span", { className: "name" });
  const state = make("span", { className: "state" });
  const buttons = make("div", { className: "buttons" });
  const fill = make("div");
  const bar = make("div", { className: "bar" }, fill);
  const row = make("li", {}, name, buttons, state, bar);
  let shown;
  row.update = (job) => {
    // The name of a result also tells what was done.
    name.textContent = job.results?.length === 1 ? job.results[0].name : job.name;
    state.textContent = describe(job);
    fill.style.width = `${barPercent(job)}%`;
    if (job.status === "running") {
      Object.assign(bar, { role: "progressbar", ariaLabel: job.name, ariaValueNow: job.percent });
    } else {
      bar.removeAttribute("role");
    }
    if (shown === job.status) return;
    shown = job.status;
    row.className = job.status;
    bar.hidden = isFinished(job) && !(job.status === "done" && isCompression(job));
    buttons.replaceChildren(...jobButtons(job));
    if (isFinished(job)) {
      for (const warning of job.warnings) {
        row.append(make("p", { className: "warning" }, `${text.warning}: ${text.warnings?.[warning] ?? warning}`));
      }
    }
  };
  return row;
}

function describe(job) {
  switch (job.status) {
    case "running":
      return text.running(job.percent);
    case "done":
      return isCompression(job)
        ? sizes(job.input_bytes, outputBytes(job))
        : `${text.done}, ${formatSize(outputBytes(job))}`;
    case "failed":
      return `${text.failed}: ${errorText(job.error)}`;
    default:
      return text[job.status];
  }
}

function barPercent(job) {
  if (job.status === "running") return job.percent;
  if (job.status !== "done") return 0;
  return (outputBytes(job) * 100) / job.input_bytes;
}

function jobButtons(job) {
  if (!isFinished(job)) {
    const cancel = { type: "button", ariaLabel: text.cancelName(job.name), onclick: () => cancelJob(job) };
    return [make("button", cancel, text.cancel)];
  }
  const remove = { type: "button", className: "quiet", ariaLabel: text.removeName(job.name), onclick: () => removeJob(job) };
  const results = job.results ?? [];
  const types = results.map((result) => result.name.split(".").pop().toUpperCase());
  if (new Set(types).size < types.length) {
    const link = { className: "button", href: `/api/jobs/${job.id}/results.zip`, download: "", ariaLabel: text.downloadName(job.name) };
    return [make("a", link, text.downloadFiles(results.length)), make("button", remove, text.remove)];
  }
  const downloads = results.map((result, index) => {
    const link = { className: "button", href: `/api/jobs/${job.id}/results/${index}`, download: result.name, ariaLabel: text.downloadName(result.name) };
    // Tells a video from its subtitles and thumbnail.
    const type = types.length > 1 ? ` ${types[index]}` : "";
    return make("a", link, text.download + type);
  });
  return [...downloads, make("button", remove, text.remove)];
}
