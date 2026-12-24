//! Application state, autosave cadence, and draft bookkeeping.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::editor::Editor;
use crate::storage::Storage;

const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Editing,
    SaveAs { input: String },
    ClearConfirm,
}

impl Mode {
    pub fn is_editing(&self) -> bool {
        matches!(self, Mode::Editing)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveState {
    Saved,
    Modified,
    AutoSaved,
    SaveFailed(String),
}

/// Fingerprint of the last frame the raw editor painted to the physical
/// terminal. The raw renderer skips repainting when the viewport is unchanged,
/// so an idle app stops re-clearing and re-painting the whole editor 10×/s —
/// that continuous clear+paint is what the terminal occasionally renders
/// mid-frame as a visible blank flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawFrameKey {
    pub area: (u16, u16, u16, u16),
    pub scroll_row: usize,
    pub content_rev: u64,
}

pub struct App {
    pub editor: Editor,
    pub mode: Mode,
    pub draft_path: PathBuf,
    pub dirty: bool,
    pub save_state: SaveState,
    pub scroll_row: usize,
    /// Last rendered main editor height (for PageUp/PageDown).
    pub last_main_viewport_h: u16,
    /// Editor area rectangle (x, y, width, height) from the last render frame.
    pub editor_area: (u16, u16, u16, u16),
    /// Short, non-modal hint (e.g. clear/export feedback).
    pub toast: Option<String>,
    /// True while the raw-drawn editor area still holds stale glyphs that need
    /// erasing before the next draw.  Set when an overlay mode opens; the editor
    /// is painted outside ratatui's buffer, so ratatui cannot clear it itself.
    pub raw_clear_pending: bool,
    /// Key of the last frame `raw_render_editor` painted, or `None` when the
    /// physical editor area may hold stale glyphs (first frame, or right after
    /// an overlay erased it) and must be repainted in full.
    pub last_raw: Option<RawFrameKey>,
    /// Last moment the buffer became dirty; used for debounced autosave.
    dirty_since: Option<Instant>,
    pub should_quit: bool,
}

impl App {
    pub fn new(draft_path: PathBuf, initial_text: String) -> Self {
        Self {
            editor: Editor::from_text(&initial_text),
            mode: Mode::Editing,
            draft_path,
            dirty: false,
            save_state: SaveState::Saved,
            scroll_row: 0,
            last_main_viewport_h: 10,
            editor_area: (0, 0, 80, 10),
            toast: None,
            raw_clear_pending: false,
            last_raw: None,
            dirty_since: None,
            should_quit: false,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.toast = None;
        if !self.dirty {
            self.dirty = true;
            self.save_state = SaveState::Modified;
        }
        self.dirty_since = Some(Instant::now());
    }

    pub fn clear_to_empty(&mut self) {
        self.editor.clear_all();
        self.scroll_row = 0;
        self.mark_dirty();
    }

    /// A clean buffer needs no write. A failed save leaves the editor open
    /// with the error visible and the unsaved text available for export.
    pub fn request_quit(&mut self, storage: &Storage) {
        self.should_quit = !self.dirty || self.flush_draft(storage, true).is_ok();
    }

    /// Periodic autosave: dirty flag + timer (does not write on every keystroke).
    pub fn tick_autosave(&mut self, storage: &Storage) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        let since = match self.dirty_since {
            Some(t) => t,
            None => return Ok(()),
        };
        if since.elapsed() < AUTOSAVE_INTERVAL {
            return Ok(());
        }
        // A failed autosave must NOT kill the session: the draft still lives
        // in RAM.  flush_draft already records SaveState::SaveFailed (red
        // status bar); re-arm the debounce and keep editing, retrying later.
        if self.flush_draft(storage, false).is_err() {
            self.dirty_since = Some(Instant::now());
        }
        Ok(())
    }

    /// Writes the default draft if dirty, or when `force` is true.
    pub fn flush_draft(&mut self, storage: &Storage, force: bool) -> Result<(), String> {
        if !self.dirty && !force {
            return Ok(());
        }
        let text = self.editor.to_text();
        match storage.save_draft(&text) {
            Ok(()) => {
                self.dirty = false;
                self.dirty_since = None;
                if force {
                    self.save_state = SaveState::Saved;
                } else {
                    self.save_state = SaveState::AutoSaved;
                }
                Ok(())
            }
            Err(e) => {
                self.save_state = SaveState::SaveFailed(e.clone());
                Err(e)
            }
        }
    }

    /// Adjusts `scroll_row` (visual-row offset) so the cursor stays on screen.
    pub fn ensure_cursor_visible(&mut self, viewport_h: u16, viewport_w: u16) {
        let cursor_vrow = self.editor.cursor_visual_row(viewport_w);
        let v = viewport_h as usize;
        if cursor_vrow < self.scroll_row {
            self.scroll_row = cursor_vrow;
        } else if cursor_vrow >= self.scroll_row + v {
            self.scroll_row = cursor_vrow.saturating_sub(v.saturating_sub(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_autosave_preserves_changes_and_rearms_timer() {
        let storage = Storage {
            draft_path: std::env::current_exe().unwrap().join("draft.txt"),
        };
        let mut app = App::new(storage.draft_path.clone(), "draft".into());
        app.mark_dirty();
        let before = Instant::now();
        app.dirty_since = Some(before - AUTOSAVE_INTERVAL);
        app.tick_autosave(&storage).unwrap();
        assert!(app.dirty && !app.should_quit);
        assert_eq!(app.editor.to_text(), "draft");
        assert!(matches!(app.save_state, SaveState::SaveFailed(_)));
        assert!(app.dirty_since.unwrap() >= before);
    }
}
