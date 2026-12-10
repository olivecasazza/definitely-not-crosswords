//! Cloudflare Turnstile bot check for the sign-up, login and reset forms.
//!
//! The site key comes from `/api/config` (`turnstileSiteKey`); with none, no
//! widget renders and the server skips the check. The widget is rendered
//! explicitly because this is a single-page app: Turnstile's automatic
//! rendering only scans the page once, when its script loads, so a form that
//! mounts later would never get a widget. The solved token lands in a hidden
//! `cf-turnstile-response` input inside the widget; [`token`] reads it at
//! submit time and [`reset`] gets a fresh one after a refusal (tokens are
//! single-use).

use dioxus::prelude::*;
use js_sys::{Function, Object, Reflect};
use wasm_bindgen::{JsCast, JsValue};

const SCRIPT_ID: &str = "cf-turnstile-script";
const SCRIPT_SRC: &str = "https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit";
const CONTAINER_ID: &str = "cf-turnstile-widget";
const RESPONSE_FIELD: &str = "cf-turnstile-response";

fn document() -> Option<web_sys::Document> {
    web_sys::window()?.document()
}

fn ensure_script() {
    let Some(doc) = document() else { return };
    if doc.get_element_by_id(SCRIPT_ID).is_some() {
        return;
    }
    let Ok(script) = doc.create_element("script") else {
        return;
    };
    let _ = script.set_attribute("id", SCRIPT_ID);
    let _ = script.set_attribute("src", SCRIPT_SRC);
    let _ = script.set_attribute("async", "");
    if let Some(head) = doc.head() {
        let _ = head.append_child(&script);
    }
}

/// `window.turnstile`, once its script has loaded.
fn api() -> Option<JsValue> {
    let window = web_sys::window()?;
    let api = Reflect::get(&window, &JsValue::from_str("turnstile")).ok()?;
    (!api.is_undefined() && !api.is_null()).then_some(api)
}

fn call(api: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let function: Function = Reflect::get(api, &JsValue::from_str(method))?.dyn_into()?;
    match args {
        [] => function.call0(api),
        [a] => function.call1(api, a),
        [a, b] => function.call2(api, a, b),
        _ => Err(JsValue::from_str("unsupported arity")),
    }
}

/// The solved token, if the user has passed the check.
pub fn token() -> Option<String> {
    let input = document()?
        .query_selector(&format!("#{CONTAINER_ID} input[name=\"{RESPONSE_FIELD}\"]"))
        .ok()??;
    let value = input.dyn_into::<web_sys::HtmlInputElement>().ok()?.value();
    (!value.is_empty()).then_some(value)
}

/// Discard the used token and run the check again.
pub fn reset() {
    if let Some(api) = api() {
        let _ = call(
            &api,
            "reset",
            &[JsValue::from_str(&format!("#{CONTAINER_ID}"))],
        );
    }
}

/// User-facing text for a server error, translating the bot-check refusal.
pub fn explain(error: String) -> String {
    if error.contains("CAPTCHA_FAILED") {
        "Complete the bot check, then try again.".to_string()
    } else {
        error
    }
}

/// The widget. Renders nothing when `site_key` is `None`.
#[component]
pub fn Turnstile(site_key: Option<String>) -> Element {
    let mut failed = use_signal(|| false);
    // The site key arrives with `/api/config`, usually after first render, so
    // the effect re-runs when the prop changes rather than capturing None.
    use_effect(use_reactive((&site_key,), move |(key,)| {
        let Some(key) = key else { return };
        ensure_script();
        wasm_bindgen_futures::spawn_local(async move {
            // Wait for the script (up to ~10 s), then render into our container.
            for _ in 0..100 {
                if let Some(api) = api() {
                    let options = Object::new();
                    let _ = Reflect::set(&options, &"sitekey".into(), &key.as_str().into());
                    let _ = Reflect::set(
                        &options,
                        &"response-field-name".into(),
                        &RESPONSE_FIELD.into(),
                    );
                    let target: JsValue = format!("#{CONTAINER_ID}").into();
                    if call(&api, "render", &[target, options.into()]).is_err() {
                        failed.set(true);
                    }
                    return;
                }
                gloo_timers::future::TimeoutFuture::new(100).await;
            }
            failed.set(true);
        });
    }));
    if site_key.is_none() {
        return rsx! {};
    }
    rsx! {
        div { id: CONTAINER_ID, class: "turnstile" }
        if failed() {
            p { class: "form-error", role: "alert",
                "The bot check could not load. Allow challenges.cloudflare.com (for example in a content blocker), then reload the page."
            }
        }
    }
}
