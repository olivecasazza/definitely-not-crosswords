//! Admin discounts: codes with redemption counts; create, toggle, delete.

use crate::components::ui::{self, Drawer};
use crate::net::{mutation, query, trpc_err_msg};
use dioxus::prelude::*;
use panel_kit::badge::BadgeTone;
use panel_kit::widgets::button::Button;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Discount {
    id: String,
    code: String,
    name: String,
    amount_type: String,
    amount: i64,
    duration: String,
    max_redemptions: Option<i64>,
    times_redeemed: i64,
    expires_at: Option<String>,
    is_active: bool,
    test_mode: bool,
}

// ── discount formatting helpers ──────────────────────────────────────────────

fn format_amount(d: &Discount) -> String {
    if d.amount_type == "PERCENT" {
        format!("{}%", d.amount)
    } else {
        // stored as cents
        format!("${:.2}", d.amount as f64 / 100.0)
    }
}

fn format_duration(d: &Discount) -> &'static str {
    match d.duration.as_str() {
        "ONCE" => "Once",
        "FOREVER" => "Forever",
        _ => "Repeating",
    }
}

fn format_expiry(s: &Option<String>) -> String {
    match s {
        None => "—".to_string(),
        Some(v) => {
            // ISO date string: take the date part only (before 'T')
            v.split('T').next().unwrap_or(v).to_string()
        }
    }
}

#[component]
pub fn AdminDiscounts(mobile_ro: bool) -> Element {
    let mut discounts = use_signal(Vec::<Discount>::new);
    let mut discounts_loading = use_signal(|| true);
    let mut discount_saving = use_signal(|| false);
    let mut saving_ids = use_signal(Vec::<String>::new);
    let mut discount_message = use_signal(String::new);
    let mut discount_error = use_signal(String::new);
    let mut pending_delete = use_signal(|| Option::<Discount>::None);

    // discount create form
    let mut f_code = use_signal(String::new);
    let mut f_name = use_signal(String::new);
    let mut f_amount_type = use_signal(|| "PERCENT".to_string());
    let mut f_amount = use_signal(String::new);
    let mut f_amount_err = use_signal(String::new);
    let mut f_duration = use_signal(|| "ONCE".to_string());
    let mut f_duration_months = use_signal(String::new);
    let mut f_max_redemptions = use_signal(String::new);
    let mut f_expires_at = use_signal(String::new); // YYYY-MM-DD from date input
    let mut f_test_mode = use_signal(|| false);

    let mut creating = use_signal(|| false);

    let refresh_discounts = move || {
        spawn_local(async move {
            match query("discount.listForAdmin", None).await {
                Ok(v) => {
                    discounts.set(serde_json::from_value(v).unwrap_or_default());
                }
                Err(e) => discount_error.set(trpc_err_msg(e)),
            }
            discounts_loading.set(false);
        });
    };
    use_effect(move || refresh_discounts());

    // ── discount create submit ────────────────────────────────────────────
    let create_code = move |_: FormEvent| {
        let code = f_code.read().trim().to_uppercase();
        let name = f_name.read().trim().to_string();
        let amount_type = f_amount_type.read().clone();
        let duration = f_duration.read().clone();

        let raw_amount: f64 = match f_amount.read().parse() {
            Ok(v) => v,
            Err(_) => {
                f_amount_err.set("Enter an amount greater than 0".to_string());
                return;
            }
        };
        if !raw_amount.is_finite() || raw_amount <= 0.0 {
            f_amount_err.set("Enter an amount greater than 0".to_string());
            return;
        }
        f_amount_err.set(String::new());
        // FIXED: front-end enters dollars, server wants cents
        let amount = if amount_type == "FIXED" {
            (raw_amount * 100.0).round() as i64
        } else {
            raw_amount as i64
        };

        let duration_in_months: Option<i64> = if duration == "REPEATING" {
            f_duration_months
                .read()
                .parse::<i64>()
                .ok()
                .filter(|&n| n > 0)
        } else {
            None
        };
        let max_redemptions: Option<i64> = f_max_redemptions
            .read()
            .parse::<i64>()
            .ok()
            .filter(|&n| n > 0);
        // date input gives YYYY-MM-DD; zod wants RFC3339
        let expires_at: Option<String> = {
            let v = f_expires_at.read().trim().to_string();
            if v.is_empty() {
                None
            } else {
                Some(format!("{v}T00:00:00.000Z"))
            }
        };
        let test_mode = *f_test_mode.read();

        discount_saving.set(true);
        discount_message.set(String::new());
        discount_error.set(String::new());

        spawn_local(async move {
            let mut input = json!({
                "code": code,
                "name": name,
                "amountType": amount_type,
                "amount": amount,
                "duration": duration,
                "testMode": test_mode,
            });
            if let Some(dm) = duration_in_months {
                input["durationInMonths"] = json!(dm);
            }
            if let Some(mr) = max_redemptions {
                input["maxRedemptions"] = json!(mr);
            }
            if let Some(ea) = expires_at {
                input["expiresAt"] = json!(ea);
            }

            match mutation("discount.create", Some(input)).await {
                Ok(_) => {
                    discount_message.set(format!("Created code {code}."));
                    // reset form
                    f_code.set(String::new());
                    f_name.set(String::new());
                    f_amount_type.set("PERCENT".to_string());
                    f_amount.set(String::new());
                    f_duration.set("ONCE".to_string());
                    f_duration_months.set(String::new());
                    f_max_redemptions.set(String::new());
                    f_expires_at.set(String::new());
                    f_test_mode.set(false);
                    refresh_discounts();
                }
                Err(e) => discount_error.set(trpc_err_msg(e)),
            }
            discount_saving.set(false);
        });
    };

    rsx! {
        if !mobile_ro {
            div { class: "row admin-toolbar",
                Button {
                    class: "pk-btn primary",
                    on_press: move |_| {
                        discount_message.set(String::new());
                        discount_error.set(String::new());
                        creating.set(true);
                    },
                    "New code"
                }
            }
        }
        div { class: "admin-table-box",
                div { class: "col admin-col-fill-hidden",
                    if !discount_message.read().is_empty() {
                        div { class: "app-card success admin-panel-tight",
                            {discount_message.read().clone()}
                        }
                    }
                    if !discount_error.read().is_empty() {
                        div { class: "app-card error admin-panel-tight",
                            {discount_error.read().clone()}
                        }
                    }
                    {
                        use panel_kit::widgets::data_table::{
                            Align, Control, DataColumnSpec, DataTable, TableData, TableDefaults,
                            Value as Cell,
                        };
                        use panel_kit::widgets::meter::meter;
                        use panel_kit_core::widgets::meter::MeterModel;
                        let rows: Vec<Discount> = discounts.read().clone();
                        let mut columns = vec![
                            DataColumnSpec::new("code", "Code"),
                            DataColumnSpec::new("name", "Name").narrow(),
                            DataColumnSpec::new("amount", "Amount").align(Align::Right).width("10ch"),
                            DataColumnSpec::new("duration", "Duration").enumerated().narrow().width("12ch"),
                            DataColumnSpec::new("redemptions", "Redemptions").number().width("16ch"),
                            DataColumnSpec::new("expires", "Expires").narrow().width("14ch"),
                            DataColumnSpec::new("test", "Test").enumerated().narrow().width("8ch"),
                            DataColumnSpec::new("status", "Status").enumerated().width("11ch"),
                        ];
                        if !mobile_ro {
                            columns.push(DataColumnSpec::new("actions", "Actions").unsorted().unfiltered().width("36ch"));
                        }
                        let amounts: Vec<String> = rows.iter().map(format_amount).collect();
                        let expiries: Vec<String> = rows.iter().map(|d| format_expiry(&d.expires_at)).collect();
                        let mut builder = TableData::builder(&columns);
                        for (i, d) in rows.iter().enumerate() {
                            builder.row(&d.id, [
                                Cell::Text(&d.code),
                                Cell::Text(&d.name),
                                Cell::Text(&amounts[i]),
                                Cell::Text(format_duration(d)),
                                Cell::Number(d.times_redeemed as f64),
                                Cell::Text(&expiries[i]),
                                Cell::Text(if d.test_mode { "test" } else { "live" }),
                                Cell::Text(if d.is_active { "active" } else { "inactive" }),
                                Cell::Missing,
                            ]);
                        }
                        let data = builder.build();
                        let cell = move |(row, col): (usize, usize)| -> Element {
                            let Some(d) = rows.get(row) else { return rsx! {} };
                            match col {
                                0 => rsx! { span { class: "admin-mono", "{d.code}" } },
                                1 => rsx! { span { class: "muted", "{d.name}" } },
                                2 => rsx! { span { class: "muted", "{amounts[row]}" } },
                                3 => rsx! { span { class: "muted", {format_duration(d)} } },
                                4 => match d.max_redemptions {
                                    Some(max) => meter(&MeterModel {
                                        label: format!("{} redemptions", d.code),
                                        ratio: if max > 0 { d.times_redeemed as f64 / max as f64 } else { 0.0 },
                                        text: format!("{} / {max}", d.times_redeemed),
                                        color: None,
                                    }),
                                    None => rsx! { span { class: "muted", "{d.times_redeemed} / ∞" } },
                                },
                                5 => rsx! { span { class: "muted", "{expiries[row]}" } },
                                6 => if d.test_mode {
                                    ui::tag("test", BadgeTone::Neutral)
                                } else {
                                    rsx! { span { class: "muted", "—" } }
                                },
                                7 => ui::tag(
                                    if d.is_active { "active" } else { "inactive" },
                                    if d.is_active { BadgeTone::Ok } else { BadgeTone::Warn },
                                ),
                                _ => {
                                    let is_busy = saving_ids.read().contains(&d.id);
                                    let is_active = d.is_active;
                                    let id = d.id.clone();
                                    let code = d.code.clone();
                                    let d_for_delete = d.clone();
                                    rsx! {
                                        span { class: "row admin-gap",
                                            Button {
                                                                                                disabled: is_busy,
                                                on_press: move |_| {
                                                    let id = id.clone();
                                                    let code = code.clone();
                                                    let next_active = !is_active;
                                                    saving_ids.write().push(id.clone());
                                                    discount_message.set(String::new());
                                                    discount_error.set(String::new());
                                                    spawn_local(async move {
                                                        match mutation("discount.setActive", Some(json!({"id": id, "isActive": next_active}))).await {
                                                            Ok(_) => {
                                                                let state = if next_active { "active" } else { "inactive" };
                                                                discount_message.set(format!("{code} is now {state}."));
                                                                refresh_discounts();
                                                            }
                                                            Err(e) => {
                                                                discount_error.set(trpc_err_msg(e));
                                                                refresh_discounts();
                                                            }
                                                        }
                                                        saving_ids.write().retain(|x| x != &id);
                                                    });
                                                },
                                                if is_active { "Deactivate" } else { "Activate" }
                                            }
                                            Button {
                                                                                                class: "pk-btn danger",
                                                disabled: is_busy,
                                                on_press: move |_| pending_delete.set(Some(d_for_delete.clone())),
                                                "Delete"
                                            }
                                        }
                                    }
                                }
                            }
                        };
                        let empty = if *discounts_loading.read() { "Loading discounts…" } else { "No discount codes yet." };
                        rsx! {
                            DataTable {
                                id: "admin-discounts",
                                label: "Discount codes",
                                columns,
                                data,
                                cell: cell,
                                defaults: TableDefaults::default(),
                                toolbar: vec![Control::Quick, Control::Export, Control::Tally],
                                empty: rsx! { span { class: "muted", "{empty}" } },
                            }
                        }
                    }
                }
        }
        if creating() {
            Drawer {
                title: "New discount code".to_string(),
                on_close: move |_| creating.set(false),
                if !discount_message.read().is_empty() {
                    div { class: "app-card success admin-panel-tight", {discount_message.read().clone()} }
                }
                if !discount_error.read().is_empty() {
                    div { class: "app-card error admin-panel-tight", {discount_error.read().clone()} }
                }
                form {
                    class: "admin-form",
                    onsubmit: create_code,

                    label { class: "col",
                        span { class: "muted admin-label", "Code" }
                        input {
                            class: "pk-input",
                            r#type: "text",
                            placeholder: "LAUNCH50",
                            minlength: "3",
                            maxlength: "256",
                            required: true,
                            value: "{f_code}",
                            oninput: move |e| f_code.set(e.value()),
                        }
                    }
                    label { class: "col",
                        span { class: "muted admin-label", "Name" }
                        input {
                            class: "pk-input",
                            r#type: "text",
                            placeholder: "Launch promo",
                            minlength: "2",
                            maxlength: "120",
                            required: true,
                            value: "{f_name}",
                            oninput: move |e| f_name.set(e.value()),
                        }
                    }
                    label { class: "col",
                        span { class: "muted admin-label", "Amount type" }
                        select {
                            class: "pk-select",
                            value: "{f_amount_type}",
                            oninput: move |e| f_amount_type.set(e.value()),
                            option { value: "PERCENT", "Percent" }
                            option { value: "FIXED", "Fixed" }
                        }
                    }
                    label { class: "col",
                        span { class: "muted admin-label", "Amount" }
                        div { class: "row admin-inline-tight",
                            input {
                                class: "pk-input admin-grow-min0",
                                r#type: "number",
                                min: "1",
                                step: "1",
                                required: true,
                                value: "{f_amount}",
                                oninput: move |e| {
                                    f_amount.set(e.value());
                                    f_amount_err.set(String::new());
                                },
                            }
                            span { class: "muted admin-note admin-nowrap",
                                if f_amount_type.read().as_str() == "PERCENT" { "%" } else { "USD" }
                            }
                        }
                        if !f_amount_err.read().is_empty() {
                            span { class: "error admin-tag-plain",
                                {f_amount_err.read().clone()}
                            }
                        }
                        if f_amount_type.read().as_str() == "FIXED" {
                            span { class: "muted admin-tag-plain", "Enter dollars (e.g. 10 = $10.00)" }
                        } else {
                            span { class: "muted admin-tag-plain", "1–100" }
                        }
                    }
                    label { class: "col",
                        span { class: "muted admin-label", "Duration" }
                        select {
                            class: "pk-select",
                            value: "{f_duration}",
                            oninput: move |e| f_duration.set(e.value()),
                            option { value: "ONCE", "Once (first payment only)" }
                            option { value: "FOREVER", "Forever" }
                            option { value: "REPEATING", "Repeating" }
                        }
                    }
                    if f_duration.read().as_str() == "REPEATING" {
                        label { class: "col",
                            span { class: "muted admin-label", "Duration in months" }
                            input {
                                class: "pk-input",
                                r#type: "number",
                                min: "1",
                                step: "1",
                                placeholder: "e.g. 3",
                                value: "{f_duration_months}",
                                oninput: move |e| f_duration_months.set(e.value()),
                            }
                        }
                    }
                    label { class: "col",
                        span { class: "muted admin-label", "Max redemptions" }
                        input {
                            class: "pk-input",
                            r#type: "number",
                            min: "1",
                            step: "1",
                            placeholder: "Unlimited",
                            value: "{f_max_redemptions}",
                            oninput: move |e| f_max_redemptions.set(e.value()),
                        }
                    }
                    label { class: "col",
                        span { class: "muted admin-label", "Expires at" }
                        input {
                            class: "pk-input",
                            r#type: "date",
                            value: "{f_expires_at}",
                            oninput: move |e| f_expires_at.set(e.value()),
                        }
                    }
                    label { class: "admin-inline admin-form-wide",
                        input {
                            r#type: "checkbox",
                                                        checked: *f_test_mode.read(),
                            oninput: move |e| f_test_mode.set(e.value() == "true"),
                        }
                        span { class: "admin-label", "Test mode" }
                        span { class: "admin-note", "Test-mode codes only work on test-mode checkouts." }
                    }
                    div { class: "admin-form-wide",
                        Button {
                            on_press: move |_| {},
                            class: "pk-btn primary",
                            r#type: "submit",
                            disabled: *discount_saving.read(),
                            if *discount_saving.read() { "Saving…" } else { "Create code" }
                        }
                    }
                }
            }
        }
        {
            pending_delete.read().clone().map(|d| {
                let del_id = d.id.clone();
                let del_code = d.code.clone();
                let busy = saving_ids.read().contains(&del_id);
                rsx! {
                    crate::components::ui::ConfirmModal {
                        title: format!("Delete {del_code}?"),
                        body: "This permanently deletes the code here and in Lemon Squeezy.".to_string(),
                        confirm_label: "Delete".to_string(),
                        busy,
                        on_confirm: move |_| {
                            let id = del_id.clone();
                            let code = del_code.clone();
                            saving_ids.write().push(id.clone());
                            discount_message.set(String::new());
                            discount_error.set(String::new());
                            spawn_local(async move {
                                match mutation("discount.remove", Some(json!({"id": id}))).await {
                                    Ok(_) => {
                                        discount_message.set(format!("Deleted code {code}."));
                                        refresh_discounts();
                                    }
                                    Err(e) => {
                                        discount_error.set(trpc_err_msg(e));
                                        refresh_discounts();
                                    }
                                }
                                saving_ids.write().retain(|x| x != &id);
                                pending_delete.set(None);
                            });
                        },
                        on_cancel: move |_| pending_delete.set(None),
                    }
                }
            })
        }
    }
}
