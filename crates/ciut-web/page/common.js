import { TEXT } from "./text.js";

export const $ = (id) => document.getElementById(id);

/** The texts in the current language. */
export let text = TEXT.en;
export function setText(language) {
  text = TEXT[language] ?? TEXT.en;
}

export class ServerError extends Error {
  constructor({ code, message }) {
    super(message);
    this.code = code;
  }
}
export const offline = () => new ServerError({ code: "offline" });

/** Translates when it is shown, so it follows the language. */
export function errorText(error) {
  const translation = text.errors[error.code] ?? error.message;
  return typeof translation === "function" ? translation({ ...error, message: error.message, formatSize }) : translation;
}

export async function request(method, path, body, signal) {
  const response = await fetch(path, {
    method,
    headers: body && { "content-type": "application/json" },
    body: body && JSON.stringify(body),
    signal,
  }).catch((error) => {
    throw error.name === "AbortError" ? error : offline();
  });
  if (!response.ok) {
    const error = await response.json().catch(() => ({ code: "unknown", message: response.statusText }));
    throw new ServerError(error);
  }
  return response.status === 204 ? undefined : response.json();
}

/** Creates an element. Properties in `data` keep their names, and children can be text. */
export function make(tag, data = {}, ...children) {
  const element = Object.assign(document.createElement(tag), data);
  element.append(...children);
  return element;
}

/** Sizes as in the rest of Ciut: powers of 1000 and one decimal. */
export function formatSize(bytes) {
  if (bytes < 1000) return `${bytes} B`;
  for (const unit of ["KB", "MB", "GB"]) {
    bytes /= 1000;
    if (bytes < 999.95 || unit === "GB") return `${bytes.toFixed(1)} ${unit}`;
  }
}
