//! Every text that the user sees, so a language is one value of [`Text`].

use ciut_core::{Error, Language, Tool, download::DownloadError};

pub struct Text {
    pub language: Language,
    pub actions: &'static str,
    pub selected_files: &'static str,
    pub no_actions: &'static str,
    pub select_first: &'static str,
    pub compress: &'static str,
    pub options: &'static str,
    /// In the order of `Preset::ALL`.
    pub presets: [&'static str; 3],
    pub replace_originals: &'static str,
    pub confirm_replace: &'static str,
    pub confirm_replace_detail: &'static str,
    pub confirm_quit: &'static str,
    pub confirm_quit_detail: &'static str,
    pub queue: &'static str,
    pub queue_empty: &'static str,
    pub waiting: &'static str,
    pub done: &'static str,
    /// Done, failed, or cancelled.
    pub finished: &'static str,
    pub saved: &'static str,
    pub not_smaller: &'static str,
    pub cancelled: &'static str,
    pub failed: &'static str,
    pub warning: &'static str,
    pub saved_as: &'static str,
    pub empty_folder: &'static str,
    pub nothing_selected: &'static str,
    pub parent_folder: &'static str,
    pub all_files: &'static str,
    pub images: &'static str,
    pub videos: &'static str,
    pub audio: &'static str,
    pub selected: &'static str,
    pub added: &'static str,
    pub not_found: &'static str,
    pub not_supported: &'static str,
    pub cannot_open: &'static str,
    pub cannot_save_settings: &'static str,
    pub saves_beside: &'static str,
    pub saves_to: &'static str,
    pub find_title: &'static str,
    pub no_command: &'static str,
    pub command_use_preset: &'static str,
    pub command_select_all: &'static str,
    pub command_unselect: &'static str,
    pub command_show_selected: &'static str,
    pub command_open: &'static str,
    pub command_hidden: &'static str,
    pub command_cancel_all: &'static str,
    pub command_clear: &'static str,
    pub command_save_here: &'static str,
    pub command_save_beside: &'static str,
    pub command_doctor: &'static str,
    pub command_theme: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub theme_no_color: &'static str,
    pub command_quit: &'static str,
    pub doctor_title: &'static str,
    pub doctor_checking: &'static str,
    pub doctor_not_installed: &'static str,
    pub doctor_too_old: &'static str,
    pub needs_ffmpeg: &'static str,
    pub needs_yt_dlp: &'static str,
    pub needs_deno: &'static str,
    /// The message for a failed job.
    pub error: fn(&Error) -> String,
    pub too_small: &'static str,
    pub open_title: &'static str,
    pub open_hint: &'static str,
    pub help_title: &'static str,
    /// With the cursor on a folder.
    pub keys_folder: &'static [Key],
    /// With the cursor on a file.
    pub keys_file: &'static [Key],
    pub keys_selected: &'static [Key],
    pub keys_actions: &'static [Key],
    pub keys_options: &'static [Key],
    pub keys_queue: &'static [Key],
    pub keys_confirm: &'static [Key],
    pub keys_find: &'static [Key],
    pub help: &'static [Key],
}

impl Text {
    pub fn of(language: Language) -> &'static Self {
        match language {
            Language::English => &ENGLISH,
            Language::Indonesian => &INDONESIAN,
        }
    }
}

/// A key and what it does.
pub type Key = (&'static str, &'static str);

pub static ENGLISH: Text = Text {
    language: Language::English,
    actions: "Actions",
    selected_files: "Selected files",
    no_actions: "No action for these files yet.",
    select_first: "Select files to see actions.",
    compress: "Compress",
    options: "Options",
    presets: ["Light", "Balanced", "Max"],
    replace_originals: "Replace the original files",
    confirm_replace: "Replace the original files?",
    confirm_replace_detail: "You cannot undo this.",
    confirm_quit: "Quit and cancel the running jobs?",
    confirm_quit_detail: "Your original files stay as they are.",
    queue: "Queue",
    queue_empty: "Select files, then press Enter to run the action.",
    waiting: "waiting",
    done: "done",
    finished: "finished",
    saved: "saved",
    not_smaller: "already small, nothing saved",
    cancelled: "cancelled",
    failed: "failed",
    warning: "Warning",
    saved_as: "Saved as",
    empty_folder: "No supported files here.",
    nothing_selected: "No files selected.",
    parent_folder: "Parent folder",
    all_files: "All files",
    images: "Images",
    videos: "Videos",
    audio: "Audio",
    selected: "selected",
    added: "added to the selection",
    not_found: "Not found",
    not_supported: "Not a supported file type",
    cannot_open: "Cannot open",
    cannot_save_settings: "Cannot save the setting",
    saves_beside: "Saves beside the original",
    saves_to: "Saves to",
    find_title: "Find an action",
    no_command: "No action has this name.",
    command_use_preset: "Use preset",
    command_select_all: "Select or unselect all files",
    command_unselect: "Unselect everything",
    command_show_selected: "Show selected files or folder",
    command_open: "Open a path",
    command_hidden: "Show or hide hidden files",
    command_cancel_all: "Cancel all jobs",
    command_clear: "Remove finished jobs",
    command_save_here: "Save results in the current folder",
    command_save_beside: "Save results beside the original",
    command_doctor: "Check optional programs (doctor)",
    command_theme: "Theme",
    theme_dark: "dark",
    theme_light: "light",
    theme_no_color: "no color",
    command_quit: "Quit",
    doctor_title: "Optional programs",
    doctor_checking: "Checking...",
    doctor_not_installed: "not installed",
    doctor_too_old: "too old",
    needs_ffmpeg: "for video and audio",
    needs_yt_dlp: "for downloads",
    needs_deno: "for downloads from some sites",
    error: |error| error.to_string(),
    too_small: "Ciut needs a larger terminal (80 x 24).",
    open_title: "Open a file or folder",
    open_hint: "Type or paste a path, then press Enter.",
    help_title: "Help",
    keys_folder: &[
        ("Enter", "open"),
        ("a", "select all"),
        ("Tab", "next panel"),
        ("/", "find action"),
        ("?", "help"),
        ("q", "quit"),
    ],
    keys_file: &[
        ("Space", "select"),
        ("Enter", "run"),
        ("Tab", "next panel"),
        ("/", "find action"),
        ("?", "help"),
        ("q", "quit"),
    ],
    keys_selected: &[
        ("Space", "remove"),
        ("[ ]", "move"),
        ("Enter", "run"),
        ("s", "back"),
        ("?", "help"),
        ("q", "quit"),
    ],
    keys_actions: &[
        ("Up Down", "choose"),
        ("Enter", "run"),
        ("Tab", "next panel"),
        ("?", "help"),
        ("q", "quit"),
    ],
    keys_options: &[
        ("Up Down", "move"),
        ("Space", "choose"),
        ("Enter", "run"),
        ("Tab", "next panel"),
        ("?", "help"),
        ("q", "quit"),
    ],
    keys_queue: &[
        ("Enter", "details"),
        ("x", "cancel"),
        ("c", "clear finished"),
        ("Tab", "next panel"),
        ("?", "help"),
        ("q", "quit"),
    ],
    keys_confirm: &[("y", "yes"), ("n", "no")],
    keys_find: &[("Up Down", "choose"), ("Enter", "run"), ("Esc", "close")],
    help: &[
        ("/", "Find an action or a setting"),
        ("Tab", "Go to the next panel"),
        ("Enter", "Run the action, or open the folder"),
        ("Space", "Select or unselect a file"),
        ("a / u", "Select all files / unselect everything"),
        ("s", "Show the selected files, or go back"),
        ("[ ]", "Move a selected file up or down"),
        ("Backspace", "Go to the parent folder"),
        ("o", "Open a path"),
        ("f / .", "Filter by type / show hidden files"),
        ("r", "Read the folder again"),
        ("x / X", "Cancel the job / cancel all jobs"),
        ("c", "Remove finished jobs from the queue"),
        ("q", "Quit"),
        ("", "Drop files on the terminal or paste"),
        ("", "their paths to select them."),
    ],
};

pub static INDONESIAN: Text = Text {
    language: Language::Indonesian,
    actions: "Aksi",
    selected_files: "File terpilih",
    no_actions: "Belum ada aksi untuk file ini.",
    select_first: "Pilih file untuk melihat aksi.",
    compress: "Kompres",
    options: "Opsi",
    presets: ["Ringan", "Seimbang", "Maksimal"],
    replace_originals: "Timpa file asli",
    confirm_replace: "Timpa file asli?",
    confirm_replace_detail: "Ini tidak bisa dibatalkan.",
    confirm_quit: "Keluar dan batalkan proses?",
    confirm_quit_detail: "File asli tetap seperti semula.",
    queue: "Antrean",
    queue_empty: "Pilih file, lalu tekan Enter untuk menjalankan aksi.",
    waiting: "menunggu",
    done: "selesai",
    finished: "berakhir",
    saved: "hemat",
    not_smaller: "sudah kecil, tidak ada yang disimpan",
    cancelled: "dibatalkan",
    failed: "gagal",
    warning: "Peringatan",
    saved_as: "Disimpan di",
    empty_folder: "Tidak ada file yang didukung.",
    nothing_selected: "Belum ada file terpilih.",
    parent_folder: "Folder induk",
    all_files: "Semua file",
    images: "Gambar",
    videos: "Video",
    audio: "Audio",
    selected: "terpilih",
    added: "file ditambahkan",
    not_found: "Tidak ditemukan",
    not_supported: "Jenis file tidak didukung",
    cannot_open: "Tidak bisa membuka",
    cannot_save_settings: "Tidak bisa menyimpan setelan",
    saves_beside: "Hasil di samping file asli",
    saves_to: "Hasil ke",
    find_title: "Cari aksi",
    no_command: "Tidak ada aksi dengan nama ini.",
    command_use_preset: "Pakai preset",
    command_select_all: "Pilih atau lepas semua file",
    command_unselect: "Lepas semua pilihan",
    command_show_selected: "Tampilkan file terpilih atau folder",
    command_open: "Buka path",
    command_hidden: "Tampilkan atau sembunyikan file tersembunyi",
    command_cancel_all: "Batalkan semua proses",
    command_clear: "Hapus proses yang berakhir",
    command_save_here: "Simpan hasil di folder ini",
    command_save_beside: "Simpan hasil di samping file asli",
    command_doctor: "Cek program tambahan (doctor)",
    command_theme: "Tema",
    theme_dark: "gelap",
    theme_light: "terang",
    theme_no_color: "tanpa warna",
    command_quit: "Keluar",
    doctor_title: "Program tambahan",
    doctor_checking: "Mengecek...",
    doctor_not_installed: "belum terpasang",
    doctor_too_old: "terlalu lama",
    needs_ffmpeg: "untuk video dan audio",
    needs_yt_dlp: "untuk unduhan",
    needs_deno: "untuk unduhan dari sebagian situs",
    error: error_in_indonesian,
    too_small: "Ciut butuh terminal lebih besar (80 x 24).",
    open_title: "Buka file atau folder",
    open_hint: "Ketik atau tempel path, lalu tekan Enter.",
    help_title: "Bantuan",
    keys_folder: &[
        ("Enter", "buka"),
        ("a", "pilih semua"),
        ("Tab", "panel"),
        ("/", "cari aksi"),
        ("?", "bantuan"),
        ("q", "keluar"),
    ],
    keys_file: &[
        ("Space", "pilih"),
        ("Enter", "jalankan"),
        ("Tab", "panel"),
        ("/", "cari aksi"),
        ("?", "bantuan"),
        ("q", "keluar"),
    ],
    keys_selected: &[
        ("Space", "lepas"),
        ("[ ]", "pindah"),
        ("Enter", "jalankan"),
        ("s", "kembali"),
        ("?", "bantuan"),
        ("q", "keluar"),
    ],
    keys_actions: &[
        ("Up Down", "pilih"),
        ("Enter", "jalankan"),
        ("Tab", "panel"),
        ("?", "bantuan"),
        ("q", "keluar"),
    ],
    keys_options: &[
        ("Up Down", "geser"),
        ("Space", "pilih"),
        ("Enter", "jalankan"),
        ("Tab", "panel"),
        ("?", "bantu"),
        ("q", "keluar"),
    ],
    keys_queue: &[
        ("Enter", "detail"),
        ("x", "batal"),
        ("c", "bersihkan"),
        ("Tab", "panel"),
        ("?", "bantuan"),
        ("q", "keluar"),
    ],
    keys_confirm: &[("y", "ya"), ("n", "tidak")],
    keys_find: &[
        ("Up Down", "pilih"),
        ("Enter", "jalankan"),
        ("Esc", "tutup"),
    ],
    help: &[
        ("/", "Cari aksi atau setelan"),
        ("Tab", "Pindah ke panel berikutnya"),
        ("Enter", "Jalankan aksi, atau buka folder"),
        ("Space", "Pilih atau lepas file"),
        ("a / u", "Pilih semua file / lepas semua"),
        ("s", "Tampilkan file terpilih, atau kembali"),
        ("[ ]", "Pindahkan file terpilih naik atau turun"),
        ("Backspace", "Ke folder induk"),
        ("o", "Buka path"),
        ("f / .", "Saring jenis / file tersembunyi"),
        ("r", "Baca ulang folder"),
        ("x / X", "Batalkan proses / semua proses"),
        ("c", "Hapus proses yang berakhir dari antrean"),
        ("q", "Keluar"),
        ("", "Jatuhkan file ke terminal atau tempel"),
        ("", "path-nya untuk memilih file."),
    ],
};

/// Details from an engine stay in English.
fn error_in_indonesian(error: &Error) -> String {
    match error {
        Error::EngineMissing(tool) => format!(
            "{} belum terpasang. Cara memasang: {}",
            tool.name(),
            tool.install_hint()
        ),
        Error::Unsupported => "jenis file ini tidak didukung".into(),
        Error::InvalidInput(detail) => format!("file rusak atau tidak valid: {detail}"),
        Error::NotAFile => "ini bukan file".into(),
        Error::TargetNotReached { smallest } => {
            let smallest = ciut_core::format_size(*smallest);
            format!("target ukuran tidak tercapai, hasil terkecil {smallest}")
        }
        Error::OutputExists => "file hasil sudah ada".into(),
        Error::InputChanged => "file asli berubah selama proses, jadi tidak ditimpa".into(),
        Error::Download(error) => download_error_in_indonesian(error),
        Error::Failed(detail) => format!("proses gagal: {detail}"),
        Error::Crashed => "proses berhenti karena bug di Ciut".into(),
        other => other.to_string(),
    }
}

fn download_error_in_indonesian(error: &DownloadError) -> String {
    match error {
        DownloadError::InvalidUrl => {
            "masukkan alamat lengkap yang diawali http:// atau https://".into()
        }
        DownloadError::NoVideo => "tidak ada video di alamat ini".into(),
        DownloadError::Unavailable => {
            "video ini privat, sudah dihapus, atau tidak tersedia di wilayah ini".into()
        }
        DownloadError::LoginRequired => {
            "situs ini meminta login, dan Ciut tidak mendukungnya".into()
        }
        DownloadError::Drm => "video ini dilindungi DRM, dan Ciut tidak mendukungnya".into(),
        DownloadError::Live => "video ini sedang live atau belum dimulai".into(),
        DownloadError::Playlist => "alamat ini playlist, buka dulu untuk memilih video".into(),
        DownloadError::FormatUnavailable => "video ini tidak tersedia dalam format itu".into(),
        DownloadError::AlreadyRunning => "unduhan yang sama sedang berjalan".into(),
        DownloadError::Network => "koneksi ke situs gagal, coba lagi untuk melanjutkan".into(),
        DownloadError::YtDlp(detail) => format!(
            "{detail}\nyt-dlp versi baru mungkin mengatasi ini: {}",
            Tool::YtDlp.install_hint()
        ),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_a_terminal_of_80_columns() {
        for text in [&ENGLISH, &INDONESIAN] {
            for keys in [
                text.keys_folder,
                text.keys_file,
                text.keys_selected,
                text.keys_actions,
                text.keys_options,
                text.keys_queue,
            ] {
                let width: usize = keys
                    .iter()
                    .map(|(key, does)| key.len() + does.len() + 4)
                    .sum();
                assert!(width - 3 < 80, "{width} {keys:?}");
            }
            for (_, does) in text.help {
                assert!(does.len() <= 41, "{does}");
            }
            for label in [text.no_actions, text.select_first, text.saves_beside] {
                assert!(label.len() <= 33, "{label}");
            }
            assert!(text.replace_originals.len() <= 29);
        }
    }
}
