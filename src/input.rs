//! Keyboard routing for normal editing and modal flows.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{App, Mode, SaveState};
use crate::storage::Storage;

pub fn handle_key(app: &mut App, key: KeyEvent, storage: &Storage) -> Result<(), String> {
    // In raw mode Ctrl+C can arrive as a key event instead of SIGINT.
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c' | 'C'))
    {
        app.request_quit(storage);
        return Ok(());
    }

    match std::mem::replace(&mut app.mode, Mode::Editing) {
        Mode::SaveAs { mut input } => {
            match key.code {
                KeyCode::Esc => {
                    app.mode = Mode::Editing;
                }
                KeyCode::Enter => {
                    let path = input.trim();
                    if path.is_empty() {
                        app.save_state = SaveState::SaveFailed("empty path".to_string());
                        app.mode = Mode::Editing;
                        return Ok(());
                    }
                    let path_buf = PathBuf::from(path);
                    let text = app.editor.to_text();
                    match storage.save_as(&path_buf, &text) {
                        Ok(()) => {
                            if app.dirty {
                                app.save_state = SaveState::Modified;
                            } else {
                                app.save_state = SaveState::Saved;
                            }
                            app.toast = Some(format!("Exported to {}", path_buf.display()));
                            app.mode = Mode::Editing;
                        }
                        Err(e) => {
                            app.save_state = SaveState::SaveFailed(e);
                            app.mode = Mode::Editing;
                        }
                    }
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    input.push(c);
                    app.mode = Mode::SaveAs { input };
                }
                KeyCode::Backspace => {
                    input.pop();
                    app.mode = Mode::SaveAs { input };
                }
                KeyCode::Delete => {
                    input.clear();
                    app.mode = Mode::SaveAs { input };
                }
                _ => {
                    app.mode = Mode::SaveAs { input };
                }
            }
            Ok(())
        }
        Mode::ClearConfirm => {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    app.clear_to_empty();
                    match app.flush_draft(storage, true) {
                        Ok(()) => {
                            app.toast = Some("Cleared".to_string());
                        }
                        Err(_) => {
                            app.toast = Some("Cleared (save failed - see status)".to_string());
                        }
                    }
                    app.mode = Mode::Editing;
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    app.toast = Some("Clear canceled".to_string());
                    app.mode = Mode::Editing;
                }
                _ => {
                    app.mode = Mode::ClearConfirm;
                }
            }
            Ok(())
        }
        Mode::Editing => {
            app.mode = Mode::Editing;
            handle_editing(app, key, storage)
        }
    }
}

/// Width of the editor viewport (set by the last render frame). Used for
/// wrap-aware vertical navigation.
fn edit_width(app: &App) -> u16 {
    app.editor_area.2.max(1)
}

fn handle_editing(app: &mut App, key: KeyEvent, storage: &Storage) -> Result<(), String> {
    if key.code == KeyCode::Esc {
        app.request_quit(storage);
        return Ok(());
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('s') | KeyCode::Char('S') => {
                app.raw_clear_pending = true;
                app.mode = Mode::SaveAs {
                    input: String::new(),
                };
                return Ok(());
            }
            KeyCode::Char('l') | KeyCode::Char('L') => {
                app.raw_clear_pending = true;
                app.mode = Mode::ClearConfirm;
                return Ok(());
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Char(c) => {
            app.editor.insert_char(c);
            app.mark_dirty();
        }
        KeyCode::Enter => {
            app.editor.new_line();
            app.mark_dirty();
        }
        KeyCode::Backspace => {
            app.editor.backspace();
            app.mark_dirty();
        }
        KeyCode::Delete => {
            app.editor.delete_forward();
            app.mark_dirty();
        }
        KeyCode::Left => {
            app.editor.move_left();
        }
        KeyCode::Right => {
            app.editor.move_right();
        }
        KeyCode::Up => {
            app.editor.move_up(edit_width(app));
        }
        KeyCode::Down => {
            app.editor.move_down(edit_width(app));
        }
        KeyCode::Home => {
            app.editor.home();
        }
        KeyCode::End => {
            app.editor.end();
        }
        KeyCode::PageUp => {
            let step = app.last_main_viewport_h.max(1) as usize;
            app.editor.page_up(step, edit_width(app));
        }
        KeyCode::PageDown => {
            let step = app.last_main_viewport_h.max(1) as usize;
            app.editor.page_down(step, edit_width(app));
        }
        _ => {}
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventKind;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        }
    }

    fn unwritable_storage() -> Storage {
        // The test binary is a regular file on all supported platforms.
        Storage {
            draft_path: std::env::current_exe().unwrap().join("draft.txt"),
        }
    }

    #[test]
    fn esc_with_failing_save_stays_in_the_editor() {
        let storage = unwritable_storage();
        let mut app = App::new(storage.draft_path.clone(), "hello".to_string());
        app.mark_dirty();
        handle_key(&mut app, press(KeyCode::Esc), &storage).unwrap();
        assert!(!app.should_quit, "must not quit when the exit-save fails");
        assert!(matches!(app.save_state, SaveState::SaveFailed(_)));
        assert!(app.mode.is_editing());
        assert!(app.dirty);
        assert_eq!(app.editor.to_text(), "hello");
    }

    #[test]
    fn clean_exit_does_not_require_write_access() {
        let storage = unwritable_storage();
        let mut app = App::new(storage.draft_path.clone(), "hello".into());
        handle_key(&mut app, press(KeyCode::Esc), &storage).unwrap();
        assert!(app.should_quit);
        assert_eq!(app.save_state, SaveState::Saved);
    }

    #[test]
    fn ctrl_c_in_raw_mode_never_inserts_a_character() {
        let storage = unwritable_storage();
        for dirty in [false, true] {
            let mut app = App::new(storage.draft_path.clone(), "hello".into());
            if dirty {
                app.mark_dirty();
            }
            let mut key = press(KeyCode::Char('c'));
            key.modifiers = KeyModifiers::CONTROL;
            handle_key(&mut app, key, &storage).unwrap();
            assert_eq!(app.editor.to_text(), "hello");
            assert_eq!(app.should_quit, !dirty);
            assert_eq!(app.dirty, dirty);
        }
    }
}
