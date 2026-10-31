//! Asynchronous browser sound-file prefetch. Loading never replays a stale hit:
//! voices still originate only from the next committed presentation event.
use std::{cell::RefCell, collections::HashSet, rc::Rc};
type Loaded = (String, Result<Vec<u8>, String>);
#[derive(Default)]
pub struct PendingClips {
    pending: HashSet<String>,
    completed: Rc<RefCell<Vec<Loaded>>>,
}
impl PendingClips {
    pub fn request(&mut self, key: String, url: String) {
        if !self.pending.insert(key.clone()) {
            return;
        }
        let completed = Rc::downgrade(&self.completed);
        wasm_bindgen_futures::spawn_local(async move {
            let result = fetch_browser_audio(&url, 16 * 1024 * 1024).await;
            if let Some(completed) = completed.upgrade() {
                completed.borrow_mut().push((key, result));
            }
        });
    }
    pub fn drain(&mut self) -> Vec<Loaded> {
        let mut results = self.completed.borrow_mut();
        // Bounded admissions keep many simultaneously completed HTTP requests
        // from becoming another long main-thread header/IPC burst.
        let count = results.len().min(8);
        let completed: Vec<_> = results.drain(..count).collect();
        for (key, _) in &completed {
            self.pending.remove(key);
        }
        completed
    }
}

#[cfg(target_arch = "wasm32")]
pub async fn fetch_browser_audio(
    url: &str,
    max_bytes: usize,
) -> std::result::Result<Vec<u8>, String> {
    use wasm_bindgen::{JsCast, JsValue};
    let window = web_sys::window().ok_or("browser audio needs Window")?;
    let fetch = js_sys::Reflect::get(&window, &JsValue::from_str("__myth_audio_fetch"))
        .map_err(|e| format!("audio fetch bridge: {e:?}"))?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| "audio fetch bridge is unavailable")?;
    let request = fetch
        .call2(
            &JsValue::NULL,
            &JsValue::from_str(url),
            &JsValue::from_f64(max_bytes as f64),
        )
        .map_err(|e| format!("audio fetch: {e:?}"))?
        .dyn_into::<js_sys::Promise>()
        .map_err(|_| "audio fetch did not return a Promise")?;
    let result = wasm_bindgen_futures::JsFuture::from(request)
        .await
        .map_err(|e| format!("audio fetch: {e:?}"))?;
    let bytes = result
        .dyn_into::<js_sys::Uint8Array>()
        .map_err(|_| "audio response is not binary")?;
    if bytes.length() as usize > max_bytes {
        return Err("audio response exceeds encoded budget".into());
    }
    Ok(bytes.to_vec())
}
