//! The commands that the user finds by typing a part of their name.

use ciut_core::{Language, Preset, SavedPreset, Theme};

use crate::{actions::Action, params::preset_action, text::Text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Run(Action),
    /// The position in the list of saved presets.
    RunSaved(usize),
    UsePreset(Preset),
    Download,
    SelectAll,
    Unselect,
    ShowSelected,
    Open,
    View,
    ToggleHidden,
    Reload,
    CancelAll,
    ClearFinished,
    SaveHere,
    SaveBeside,
    Doctor,
    UseTheme(Theme),
    UseLanguage(Language),
    Help,
    Quit,
}

impl Command {
    fn all(saved: &[SavedPreset]) -> impl Iterator<Item = Self> {
        let actions = Action::ALL.into_iter().map(Self::Run);
        let presets = Preset::ALL.into_iter().map(Self::UsePreset);
        let saved = (0..saved.len())
            .filter(|&index| preset_action(&saved[index]).is_some())
            .map(Self::RunSaved);
        actions.chain(saved).chain(presets).chain([
            Self::Download,
            Self::SelectAll,
            Self::Unselect,
            Self::ShowSelected,
            Self::Open,
            Self::View,
            Self::ToggleHidden,
            Self::Reload,
            Self::CancelAll,
            Self::ClearFinished,
            Self::SaveHere,
            Self::SaveBeside,
            Self::Doctor,
            Self::UseTheme(Theme::Dark),
            Self::UseTheme(Theme::Light),
            Self::UseTheme(Theme::NoColor),
            Self::UseLanguage(Language::English),
            Self::UseLanguage(Language::Indonesian),
            Self::Help,
            Self::Quit,
        ])
    }

    /// The commands whose name contains every typed word.
    pub fn find(query: &str, text: &Text, saved: &[SavedPreset]) -> Vec<Self> {
        let query = query.to_lowercase();
        Self::all(saved)
            .filter(|command| {
                let name = command.name(text, saved).to_lowercase();
                query.split_whitespace().all(|word| name.contains(word))
            })
            .collect()
    }

    pub fn name(self, text: &Text, saved: &[SavedPreset]) -> String {
        match self {
            Self::Run(action) => action.name(text).into(),
            Self::RunSaved(index) => saved[index].name.clone(),
            Self::UsePreset(preset) => {
                let name = text.presets[preset as usize];
                format!("{}: {name}", text.command_use_preset)
            }
            Self::Download => text.command_download.into(),
            Self::SelectAll => text.command_select_all.into(),
            Self::Unselect => text.command_unselect.into(),
            Self::ShowSelected => text.command_show_selected.into(),
            Self::Open => text.command_open.into(),
            Self::View => text.command_view.into(),
            Self::ToggleHidden => text.command_hidden.into(),
            Self::Reload => text.command_reload.into(),
            Self::CancelAll => text.command_cancel_all.into(),
            Self::ClearFinished => text.command_clear.into(),
            Self::SaveHere => text.command_save_here.into(),
            Self::SaveBeside => text.command_save_beside.into(),
            Self::Doctor => text.command_doctor.into(),
            Self::UseTheme(theme) => {
                let name = match theme {
                    Theme::Dark => text.theme_dark,
                    Theme::Light => text.theme_light,
                    Theme::NoColor => text.theme_no_color,
                };
                format!("{}: {name}", text.command_theme)
            }
            // In both languages, so a user who cannot read the current one finds it.
            Self::UseLanguage(Language::English) => "Language / Bahasa: English".into(),
            Self::UseLanguage(Language::Indonesian) => "Language / Bahasa: Indonesia".into(),
            Self::Help => text.help_title.into(),
            Self::Quit => text.command_quit.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{ENGLISH, INDONESIAN};

    #[test]
    fn finds_by_any_part_of_the_name() {
        assert_eq!(
            Command::find("LIGHT theme", &ENGLISH, &[]),
            [Command::UseTheme(Theme::Light)]
        );
        let bahasa = Command::find("bahasa indo", &ENGLISH, &[]);
        assert_eq!(bahasa, [Command::UseLanguage(Language::Indonesian)]);
        assert_eq!(Command::find("kompres", &INDONESIAN, &[]).len(), 3);
        assert_eq!(
            Command::find("", &ENGLISH, &[]).len(),
            Command::all(&[]).count()
        );
        assert!(Command::find("nothing like this", &ENGLISH, &[]).is_empty());
    }
}
