//! Admin users: find an account, change its role / VIP pass / password, add one.

use crate::components::admin::{role_accent, tag_badge, verified_badge};
use crate::components::identicon::Identicon;
use crate::components::ui;
use crate::net::{mutation, query, trpc_err_msg};
use crate::store::{use_app_state, Severity};
use crossword_core::fmt::format_date;
use dioxus::prelude::*;
use panel_kit::badge::BadgeTone;
use panel_kit::widgets::button::Button;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdminUser {
    id: String,
    email: Option<String>,
    username: Option<String>,
    name: Option<String>,
    role: String,
    vip_pass: bool,
    // nullable timestamp — presence = verified
    email_verified: Option<serde_json::Value>,
    // Additive server field — older servers omit it, so default to None.
    #[serde(default)]
    created_at: Option<String>,
}

#[derive(Clone, serde::Deserialize)]
struct RoleOption {
    role: String,
    capabilities: Vec<String>,
}

#[component]
pub fn AdminUsers(mobile_ro: bool) -> Element {
    let state = use_app_state();
    let mut users_res = use_signal(|| None::<Result<Vec<AdminUser>, String>>);
    let mut role_options = use_signal(Vec::<RoleOption>::new);
    let mut saving = use_signal(|| false);
    let mut saving_role_id = use_signal(|| None::<String>);
    let mut saving_vip_id = use_signal(|| None::<String>);
    let mut user_message = use_signal(String::new);
    let mut users_error = use_signal(String::new);

    // add-user form
    let mut new_email = use_signal(String::new);
    let mut new_name = use_signal(String::new);
    let mut new_role = use_signal(|| "ADMIN".to_string());

    // detail drawer — holds the selected user's id; the row itself is looked
    // up live from `users_res` so refreshes keep the drawer in sync.
    let mut selected_id = use_signal(|| None::<String>);

    // set-password form (drawer)
    let mut pw = use_signal(String::new);
    let mut pw_confirm = use_signal(String::new);
    let mut pw_error = use_signal(String::new);
    let mut saving_pw = use_signal(|| false);

    let refresh_users = move || {
        spawn_local(async move {
            let r = query("user.listForAdmin", None)
                .await
                .map_err(trpc_err_msg)
                .and_then(|v| {
                    serde_json::from_value::<Vec<AdminUser>>(v).map_err(|e| e.to_string())
                });
            users_res.set(Some(r));
        });
    };

    use_effect(move || {
        refresh_users();
        spawn_local(async move {
            match query("user.roleOptions", None).await {
                Ok(v) => {
                    let parsed: Vec<RoleOption> = serde_json::from_value(v).unwrap_or_default();
                    if let Some(first) = parsed.first() {
                        new_role.set(first.role.clone());
                    }
                    role_options.set(parsed);
                }
                Err(e) => users_error.set(e),
            }
        });
    });

    // ── shared user mutations (table + drawer) ────────────────────────────
    let mut set_role = move |uid: String, role: String| {
        saving_role_id.set(Some(uid.clone()));
        spawn_local(async move {
            match mutation("user.setRole", Some(json!({"userId": uid, "role": role}))).await {
                Ok(_) => state.toast(Severity::Success, "Role updated."),
                Err(e) => state.toast(Severity::Error, trpc_err_msg(e)),
            }
            refresh_users();
            saving_role_id.set(None);
        });
    };
    let mut set_vip = move |uid: String, vip: bool| {
        saving_vip_id.set(Some(uid.clone()));
        spawn_local(async move {
            match mutation(
                "user.setVipPass",
                Some(json!({"userId": uid, "vipPass": vip})),
            )
            .await
            {
                Ok(_) => state.toast(Severity::Success, "VIP status updated."),
                Err(e) => state.toast(Severity::Error, trpc_err_msg(e)),
            }
            refresh_users();
            saving_vip_id.set(None);
        });
    };

    let add_user = move |_: FormEvent| {
        let email = new_email.read().trim().to_string();
        let name = new_name.read().trim().to_string();
        let role = new_role.read().clone();
        if email.is_empty() {
            return;
        }
        saving.set(true);
        user_message.set(String::new());
        users_error.set(String::new());
        spawn_local(async move {
            let input = json!({
                "email": email,
                "name": if name.is_empty() { serde_json::Value::Null } else { json!(name) },
                "role": role,
            });
            match mutation("user.upsertFromAdmin", Some(input)).await {
                Ok(_) => {
                    user_message.set(format!("{email} is now {role}."));
                    new_email.set(String::new());
                    new_name.set(String::new());
                    new_role.set("ADMIN".to_string());
                    refresh_users();
                }
                Err(e) => users_error.set(e),
            }
            saving.set(false);
        });
    };

    // open the detail drawer for a user, resetting the password form
    let mut open_drawer = move |uid: String| {
        pw.set(String::new());
        pw_confirm.set(String::new());
        pw_error.set(String::new());
        selected_id.set(Some(uid));
    };

    // set-password submit (drawer). Validation errors stay inline; the
    // mutation outcome goes through toasts.
    let mut submit_password = move |uid: String| {
        let password = pw.read().clone();
        let confirm = pw_confirm.read().clone();
        if password.len() < 8 {
            pw_error.set("Password must be at least 8 characters.".to_string());
            return;
        }
        if password != confirm {
            pw_error.set("Passwords do not match.".to_string());
            return;
        }
        pw_error.set(String::new());
        saving_pw.set(true);
        spawn_local(async move {
            match mutation(
                "user.setPassword",
                Some(json!({"userId": uid, "password": password})),
            )
            .await
            {
                Ok(_) => {
                    state.toast(Severity::Success, "Password updated.");
                    pw.set(String::new());
                    pw_confirm.set(String::new());
                }
                Err(e) => state.toast(Severity::Error, trpc_err_msg(e)),
            }
            saving_pw.set(false);
        });
    };

    // capabilities for a role
    let capabilities_for_role = move |role: &str| -> Vec<String> {
        role_options
            .read()
            .iter()
            .find(|o| o.role == role)
            .map(|o| o.capabilities.clone())
            .unwrap_or_default()
    };

    let drawer_user = selected_id
        .read()
        .as_ref()
        .and_then(|id| match &*users_res.read() {
            Some(Ok(list)) => list.iter().find(|u| &u.id == id).cloned(),
            _ => None,
        });

    let table = {
        let users_read = users_res.read();
        let loading = users_read.is_none();
        let fetch_err = match &*users_read {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        };
        let all: Vec<AdminUser> = match &*users_read {
            Some(Ok(list)) => list.clone(),
            _ => Vec::new(),
        };
        // Search and the role / verification / VIP filters are the
        // table's own (quick filter, column checklists).
        let total = all.len();
        let filtered: Vec<AdminUser> = all;

        rsx! {
            div { class: "col admin-col-fill",
                if let Some(e) = fetch_err {
                    div { class: "app-card error admin-panel-tight",
                        {e}
                    }
                }
                // ── users table ────────────────────────────────────────
                {
                    use panel_kit::widgets::data_table::{
                        Control, DataColumnSpec, DataTable, TableData, TableDefaults,
                        Value as Cell,
                    };
                    let rows: Vec<AdminUser> = filtered.clone();
                    let columns = vec![
                        DataColumnSpec::new("user", "User"),
                        DataColumnSpec::new("username", "Username").narrow(),
                        DataColumnSpec::new("verified", "Verified").enumerated().width("12ch"),
                        DataColumnSpec::new("joined", "Joined").narrow().width("15ch"),
                        DataColumnSpec::new("role", "Role").enumerated().width("15ch"),
                        DataColumnSpec::new("vip", "VIP").enumerated().width("7ch"),
                        DataColumnSpec::new("caps", "Capabilities").narrow(),
                    ];
                    let names: Vec<String> = rows.iter().map(|u| {
                        u.name.clone().or_else(|| u.email.clone()).unwrap_or_else(|| "Unnamed user".to_string())
                    }).collect();
                    let joined: Vec<String> = rows.iter().map(|u| {
                        u.created_at.as_deref().map(format_date).unwrap_or_else(|| "—".to_string())
                    }).collect();
                    let caps: Vec<Vec<String>> = rows.iter().map(|u| capabilities_for_role(&u.role)).collect();
                    let caps_text: Vec<String> = caps.iter().map(|c| c.join(" ")).collect();
                    let mut builder = TableData::builder(&columns);
                    // The user column's value carries the email too, so the
                    // quick filter finds an account by either.
                    let user_text: Vec<String> = rows.iter().enumerate().map(|(i, u)| {
                        format!("{} {}", names[i], u.email.as_deref().unwrap_or(""))
                    }).collect();
                    for (i, u) in rows.iter().enumerate() {
                        builder.row(&u.id, [
                            Cell::Text(&user_text[i]),
                            u.username.as_deref().map_or(Cell::Missing, Cell::Text),
                            Cell::Text(if u.email_verified.is_some() { "verified" } else { "pending" }),
                            Cell::Text(&joined[i]),
                            Cell::Text(&u.role),
                            Cell::Text(if u.vip_pass { "yes" } else { "no" }),
                            Cell::Text(&caps_text[i]),
                        ]);
                    }
                    let data = builder.build();
                    let cell = move |(row, col): (usize, usize)| -> Element {
                        let Some(u) = rows.get(row) else { return rsx! {} };
                        let uid = u.id.clone();
                        match col {
                            0 => rsx! {
                                div { class: "admin-med", "{names[row]}" }
                                div { class: "muted admin-note", {u.email.clone().unwrap_or_else(|| "—".to_string())} }
                            },
                            1 => rsx! { span { class: "muted", {u.username.clone().unwrap_or_else(|| "—".to_string())} } },
                            2 => verified_badge(u.email_verified.is_some()),
                            3 => rsx! { span { class: "muted admin-nowrap", "{joined[row]}" } },
                            4 if mobile_ro => tag_badge("role", u.role.clone(), Some(role_accent(&u.role))),
                            4 => {
                                let is_saving = saving_role_id.read().as_deref() == Some(uid.as_str());
                                let role = u.role.clone();
                                rsx! {
                                    span {
                                        onclick: move |e| e.stop_propagation(),
                                        onkeydown: move |e| e.stop_propagation(),
                                        select {
                                            class: "pk-select",
                                            aria_label: "Role for {names[row]}",
                                            disabled: is_saving,
                                            value: "{role}",
                                            oninput: move |e| set_role(uid.clone(), e.value()),
                                            // `selected` per option: the options can load
                                            // after the select mounts, and a select's `value`
                                            // set before its options exist is lost.
                                            for opt in role_options.read().iter() {
                                                option { value: "{opt.role}", selected: opt.role == role, {opt.role.clone()} }
                                            }
                                        }
                                    }
                                }
                            }
                            5 if mobile_ro => rsx! { span { class: "muted", if u.vip_pass { "VIP" } else { "—" } } },
                            5 => {
                                let is_saving = saving_vip_id.read().as_deref() == Some(uid.as_str());
                                let vip = u.vip_pass;
                                rsx! {
                                    span {
                                        onclick: move |e| e.stop_propagation(),
                                        onkeydown: move |e| e.stop_propagation(),
                                        input {
                                            r#type: "checkbox",
                                                                                        aria_label: "VIP pass for {names[row]}",
                                            checked: vip,
                                            disabled: is_saving,
                                            oninput: move |e| set_vip(uid.clone(), e.value() == "true"),
                                        }
                                    }
                                }
                            }
                            _ => rsx! {
                                span { class: "row admin-tight admin-wrap-all",
                                    for cap in caps[row].iter() {
                                        {ui::tag(cap, BadgeTone::Neutral)}
                                    }
                                }
                            },
                        }
                    };
                    let empty = if loading {
                        "Loading users…"
                    } else if total == 0 {
                        "No users found."
                    } else {
                        "No users match the filter."
                    };
                    rsx! {
                        DataTable {
                            id: "admin-users",
                            label: "Users",
                            columns,
                            data,
                            cell: cell,
                            defaults: TableDefaults::default(),
                            toolbar: vec![Control::Quick, Control::Filters, Control::Columns, Control::Export, Control::Tally],
                            placeholder: "filter by name, email, username",
                            on_row: move |id: String| open_drawer(id),
                            empty: rsx! { span { class: "muted", "{empty}" } },
                        }
                    }
                }
            }
        }
    };

    rsx! {
        div { class: "admin-view", hidden: drawer_user.is_some(),
            if !mobile_ro {
                    div { class: "col admin-gap",
                        // ── add user form ──────────────────────────────────────────
                        form {
                            class: "admin-form",
                            onsubmit: add_user,
                            label { class: "col",
                                span { class: "muted admin-label", "Email" }
                                input {
                                    class: "pk-input",
                                    r#type: "email",
                                    required: true,
                                    value: "{new_email}",
                                    oninput: move |e| new_email.set(e.value()),
                                }
                            }
                            label { class: "col",
                                span { class: "muted admin-label", "Name" }
                                input {
                                    class: "pk-input",
                                    r#type: "text",
                                    value: "{new_name}",
                                    oninput: move |e| new_name.set(e.value()),
                                }
                            }
                            label { class: "col",
                                span { class: "muted admin-label", "Role" }
                                select {
                                    class: "pk-select",
                                    value: "{new_role}",
                                    oninput: move |e| new_role.set(e.value()),
                                    for opt in role_options.read().iter() {
                                        option { value: "{opt.role}", {opt.role.clone()} }
                                    }
                                }
                            }
                            Button {
                                on_press: move |_| {},
                                class: "pk-btn primary",
                                r#type: "submit",
                                disabled: *saving.read(),
                                if *saving.read() { "Saving…" } else { "Add User" }
                            }
                        }

                        // ── feedback ───────────────────────────────────────────────
                        if !user_message.read().is_empty() {
                            div { class: "app-card success admin-panel-tight",
                                {user_message.read().clone()}
                            }
                        }
                        if !users_error.read().is_empty() {
                            div { class: "app-card error admin-panel-tight",
                                {users_error.read().clone()}
                            }
                        }
                    }
            }
            div { class: "admin-table-box", {table} }
        }
        if let Some(ref u) = drawer_user {
            {
                let uid = u.id.clone();
                let verified = u.email_verified.is_some();
                let display_name = u.name.clone()
                    .or_else(|| u.email.clone())
                    .unwrap_or_else(|| "Unnamed user".to_string());
                let email_text = u.email.clone().unwrap_or_else(|| "—".to_string());
                let username_text = u.username.clone().unwrap_or_else(|| "—".to_string());
                let joined_text = u.created_at.as_deref().map(format_date).unwrap_or_else(|| "—".to_string());
                let user_role = u.role.clone();
                let role_saving = saving_role_id.read().as_deref() == Some(uid.as_str());
                let vip_saving = saving_vip_id.read().as_deref() == Some(uid.as_str());
                let uid_role = uid.clone();
                let uid_vip = uid.clone();
                let uid_pw = uid.clone();

                rsx! {
                    div { class: "col admin-gap-125",
                        div { class: "row",
                            Button { on_press: move |_| selected_id.set(None), "Back" }
                        }
                            // ── identity ───────────────────────────────────────
                            div { class: "row admin-inline",
                                Identicon { seed: uid.clone(), size: 48 }
                                div { class: "col admin-tight-min0",
                                    div { class: "admin-bold",  {display_name} }
                                    div { class: "muted admin-note admin-anywhere", {email_text} }
                                    div { class: "row admin-inline",
                                        {verified_badge(verified)}
                                        span { class: "muted admin-note", {username_text} }
                                    }
                                }
                            }
                            // ── role + vip (read-only values on mobile) ────────
                            if mobile_ro {
                                div { class: "col admin-tight",
                                    span { class: "muted admin-label", "Role" }
                                    {tag_badge("role", user_role.clone(), Some(role_accent(&user_role)))}
                                }
                                div { class: "col admin-tight",
                                    span { class: "muted admin-label", "VIP pass" }
                                    span { class: "admin-text",  if u.vip_pass { "Yes" } else { "No" } }
                                }
                                div { class: "col admin-tight",
                                    span { class: "muted admin-label", "Joined" }
                                    span { class: "admin-text",  {joined_text.clone()} }
                                }
                                div { class: "muted admin-note-b",
                                    "Editing requires a desktop viewport."
                                }
                            } else {
                                label { class: "col",
                                    span { class: "muted admin-label", "Role" }
                                    select {
                                        class: "pk-select",
                                        disabled: role_saving,
                                        value: "{user_role}",
                                        oninput: move |e| set_role(uid_role.clone(), e.value()),
                                        for opt in role_options.read().iter() {
                                            option { value: "{opt.role}", selected: opt.role == user_role, {opt.role.clone()} }
                                        }
                                    }
                                }
                                label { class: "row admin-inline-btn",
                                    input {
                                        r#type: "checkbox",
                                                                                checked: u.vip_pass,
                                        disabled: vip_saving,
                                        oninput: move |e| set_vip(uid_vip.clone(), e.value() == "true"),
                                    }
                                    span { class: "admin-text",  "VIP pass" }
                                }
                            }
                            // ── set password (desktop only) ────────────────────
                            if !mobile_ro {
                                form {
                                    class: "col admin-foot-row",
                                    onsubmit: move |_| submit_password(uid_pw.clone()),
                                    span { class: "muted admin-tag",
                                        "Set password"
                                    }
                                    label { class: "col",
                                        span { class: "muted admin-label", "New password" }
                                        input {
                                            class: "pk-input",
                                            r#type: "password",
                                            autocomplete: "new-password",
                                            value: "{pw}",
                                            oninput: move |e| pw.set(e.value()),
                                        }
                                    }
                                    label { class: "col",
                                        span { class: "muted admin-label", "Confirm password" }
                                        input {
                                            class: "pk-input",
                                            r#type: "password",
                                            autocomplete: "new-password",
                                            value: "{pw_confirm}",
                                            oninput: move |e| pw_confirm.set(e.value()),
                                        }
                                    }
                                    if !pw_error.read().is_empty() {
                                        div { class: "app-card error admin-cell-sm",
                                            {pw_error.read().clone()}
                                        }
                                    }
                                    Button {
                                        on_press: move |_| {},
                                        class: "pk-btn primary",
                                        r#type: "submit",
                                        disabled: *saving_pw.read(),
                                        if *saving_pw.read() { "Saving…" } else { "Set password" }
                                    }
                                }
                            }
                    }
                }
            }
        }
    }
}
