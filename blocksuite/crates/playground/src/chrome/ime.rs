use ui::Window;

use super::*;

/// Cached per-frame software-keyboard and bottom safe-area insets (logical px).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ImeInsetsState {
    pub(crate) last_keyboard: f32,
    pub(crate) last_bottom: f32,
    pub(crate) host_override: f32,
    pub(crate) last_keyboard_height: Option<f32>,
    pub(crate) keyboard_hidden_by_toolbar: bool,
}

impl PlaygroundView {
    /// Clears dismissed/hidden keyboard flags and closes any docked keyboard tool panel,
    /// keeping the caret reveal flag ready for focus changes without requiring a `Window`.
    pub(crate) fn clear_keyboard_dismissed_state(&mut self) {
        self.keyboard_toolbar_dismissed = false;
        self.ime_insets.keyboard_hidden_by_toolbar = false;
        self.overlays.close_keyboard_toolbar_panel();
        self.editor.reveal = true;
    }

    /// Single recovery entry point when user interaction or editing actions return focus
    /// to editable content: clears dismissal state, closes any docked panel, requests the
    /// virtual keyboard when appropriate, and notifies native text-selection observers.
    pub(crate) fn restore_software_keyboard(&mut self, window: &mut Window) {
        self.clear_keyboard_dismissed_state();
        if self.wants_software_keyboard() {
            window.request_virtual_keyboard();
        }
        window.notify_text_selection_changed(&self.editor_focus);
    }

    /// Applies an explicit host-reported software keyboard height (logical px) in
    /// addition to `window.insets().ime.bottom`.
    pub fn set_host_ime_bottom(&mut self, height_px: f32) {
        self.ime_insets.host_override = height_px.max(0.0);
    }

    pub(crate) fn effective_ime_bottom(&self, window: &Window) -> f32 {
        f32::from(window.insets().ime.bottom)
            .max(self.ime_insets.host_override)
            .max(0.0)
    }

    pub(super) fn sync_ime_insets(&mut self, window: &Window) {
        let kb_inset = self.effective_ime_bottom(window);
        let eff_bottom = f32::from(window.insets().effective().bottom)
            .max(kb_inset)
            .max(0.0);
        if self.ime_insets.last_keyboard > 0.0 && kb_inset == 0.0 {
            if !self.ime_insets.keyboard_hidden_by_toolbar
                && self.overlays.keyboard_toolbar_active_panel().is_none()
            {
                self.keyboard_toolbar_dismissed = true;
                self.overlays.set_keyboard_toolbar_visible(false);
            }
        } else if kb_inset > 0.0 && self.ime_insets.last_keyboard == 0.0 {
            self.clear_keyboard_dismissed_state();
        } else if kb_inset > self.ime_insets.last_keyboard
            || eff_bottom > self.ime_insets.last_bottom
        {
            self.editor.reveal = true;
        }
        if kb_inset > 0.0
            && self.wants_software_keyboard()
            && kb_inset >= self.ime_insets.last_keyboard
        {
            self.ime_insets.last_keyboard_height = Some(kb_inset);
        }
        self.ime_insets.last_keyboard = kb_inset;
        self.ime_insets.last_bottom = eff_bottom;
        self.overlays
            .set_keyboard_toolbar_last_keyboard_height(self.ime_insets.last_keyboard_height);
    }
}
