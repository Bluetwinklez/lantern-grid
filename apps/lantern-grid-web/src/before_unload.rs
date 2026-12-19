// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Browser navigation protection for the standalone editor.

use lantern_grid_engine::Session;

fn needs_before_unload(session: &Session) -> bool {
    session.documents().iter().any(|doc| doc.is_dirty())
}

#[cfg(target_arch = "wasm32")]
pub use browser::BeforeUnload;

#[cfg(target_arch = "wasm32")]
mod browser {
    use lantern_grid_engine::Session;
    use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
    use web_sys::{Event, Window};

    const EVENT_NAME: &str = "beforeunload";

    pub struct BeforeUnload {
        window: Window,
        callback: Closure<dyn FnMut(Event)>,
    }

    impl BeforeUnload {
        pub fn sync(listener: &mut Option<Self>, session: &Session) {
            match (listener.is_some(), super::needs_before_unload(session)) {
                (false, true) => match Self::register() {
                    Ok(registered) => *listener = Some(registered),
                    Err(err) => log::warn!("couldn't register {EVENT_NAME}: {err:?}"),
                },
                (true, false) => *listener = None,
                _ => {}
            }
        }

        fn register() -> Result<Self, JsValue> {
            let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
            let callback = Closure::<dyn FnMut(Event)>::new(|event: Event| {
                event.prevent_default();
                // Older browsers also need a truthy returnValue to show their own prompt.
                let _ = js_sys::Reflect::set(event.as_ref(), &JsValue::from_str("returnValue"), &JsValue::TRUE);
            });
            window.add_event_listener_with_callback(EVENT_NAME, callback.as_ref().unchecked_ref())?;
            Ok(Self { window, callback })
        }
    }

    impl Drop for BeforeUnload {
        fn drop(&mut self) {
            let _ = self.window.remove_event_listener_with_callback(EVENT_NAME, self.callback.as_ref().unchecked_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unload_warning_tracks_dirty_workbooks_including_background_workbooks() -> Result<(), String> {
        let mut session = Session::new();
        assert!(!needs_before_unload(&session));

        let first = session.new_workbook();
        assert!(!needs_before_unload(&session));
        session.execute("cell.set", json!({"cell": "A1", "input": "42"})).map_err(|err| err.to_string())?;
        assert!(needs_before_unload(&session));

        let second = session.new_workbook();
        assert_eq!(session.active_index(), second);
        assert!(needs_before_unload(&session), "switching to a clean workbook must preserve the warning");

        session.close_document(first);
        assert!(!needs_before_unload(&session), "closing the last dirty workbook must clear the warning");
        Ok(())
    }
}
