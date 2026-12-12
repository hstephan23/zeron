use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::auth::{set_up, setup_incomplete, text};
use crate::engine::{self, rpc::Rpc, rpc::Watch};

const MAX_SETUP_RETRIES: u32 = 4;

fn default_host_kind() -> String {
    "local".to_string()
}

fn default_org_role() -> String {
    "none".to_string()
}

fn default_role() -> String {
    "viewer".to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareMember {
    #[serde(default)]
    pub user_id: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub invited_by: Option<String>,
    #[serde(default)]
    pub created_at: Json,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareSummary {
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub root_chat_id: Option<String>,
    #[serde(default)]
    pub org_id: String,
    #[serde(default)]
    pub owner_user_id: String,
    #[serde(default)]
    pub host_device_id: Option<String>,
    #[serde(default = "default_host_kind")]
    pub host_kind: String,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub repo_id: Option<String>,
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default = "default_org_role")]
    pub org_role: String,
    #[serde(default)]
    pub local_terminal_opt_in: bool,
    #[serde(default)]
    pub local_write_opt_in: bool,
    #[serde(default)]
    pub owner_only_approvals: bool,
    #[serde(default)]
    pub frozen: bool,
    #[serde(default)]
    pub acl_version: i64,
    #[serde(default)]
    pub updated_at: Json,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub members: Vec<ShareMember>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PresenceMember {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub updated_at: Json,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatComment {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub author_user_id: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub created_at: Json,
    #[serde(default)]
    pub edited_at: Json,
    #[serde(default)]
    pub deleted_at: Json,
}

struct Multiplayer {
    installed: Cell<bool>,
    epoch: Cell<u64>,
    org_id: RefCell<Option<String>>,
    shares: RefCell<HashMap<String, ShareSummary>>,
    shares_order: RefCell<Vec<String>>,
    shares_state: RefCell<&'static str>,
    shares_error: RefCell<Option<String>>,
    shares_retries: Cell<u32>,
    active_chat: RefCell<Option<String>>,
    watching_chat: RefCell<Option<String>>,
    active_retries: Cell<u32>,
    presence: RefCell<Vec<PresenceMember>>,
    presence_state: RefCell<&'static str>,
    presence_error: RefCell<Option<String>>,
    comments: RefCell<Vec<ChatComment>>,
    comments_state: RefCell<&'static str>,
    comments_error: RefCell<Option<String>>,
    shares_watch: RefCell<Option<Watch>>,
    presence_watch: RefCell<Option<Watch>>,
    comments_watch: RefCell<Option<Watch>>,
    shares_shared: RefCell<Vec<(u64, Shared)>>,
    presence_shared: RefCell<Vec<(u64, Shared)>>,
    comments_shared: RefCell<Vec<(u64, Shared)>>,
    next_window: Cell<u64>,
}

impl Default for Multiplayer {
    fn default() -> Self {
        Self {
            installed: Cell::new(false),
            epoch: Cell::new(0),
            org_id: RefCell::new(None),
            shares: RefCell::new(HashMap::new()),
            shares_order: RefCell::new(Vec::new()),
            shares_state: RefCell::new("idle"),
            shares_error: RefCell::new(None),
            shares_retries: Cell::new(0),
            active_chat: RefCell::new(None),
            watching_chat: RefCell::new(None),
            active_retries: Cell::new(0),
            presence: RefCell::new(Vec::new()),
            presence_state: RefCell::new("idle"),
            presence_error: RefCell::new(None),
            comments: RefCell::new(Vec::new()),
            comments_state: RefCell::new("idle"),
            comments_error: RefCell::new(None),
            shares_watch: RefCell::new(None),
            presence_watch: RefCell::new(None),
            comments_watch: RefCell::new(None),
            shares_shared: RefCell::new(Vec::new()),
            presence_shared: RefCell::new(Vec::new()),
            comments_shared: RefCell::new(Vec::new()),
            next_window: Cell::new(0),
        }
    }
}

thread_local! {
    static MULTIPLAYER: Rc<Multiplayer> = Rc::new(Multiplayer::default());
}

fn opt_str(v: &Option<String>) -> Value {
    v.as_deref().filter(|s| !s.is_empty()).map_or(Value::Nil, Value::from)
}

fn json_scalar(v: &Json) -> Value {
    match v {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_f64().map(Value::from).unwrap_or(Value::Nil),
        Json::String(s) => Value::from(s.as_str()),
        _ => crate::plugins::json_value(v),
    }
}

fn extract_array<'a>(item: &'a Json, keys: &[&str]) -> Option<&'a Vec<Json>> {
    if let Some(arr) = item.as_array() {
        return Some(arr);
    }
    for key in keys {
        if let Some(arr) = item.get(*key).and_then(Json::as_array) {
            return Some(arr);
        }
    }
    None
}

fn str_field(args: &Value, snake: &str, camel: &str) -> Option<String> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .map(text)
        .filter(|s| !s.trim().is_empty())
}

fn bool_field(args: &Value, snake: &str, camel: &str) -> Option<bool> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .and_then(|v| match v {
            Value::Bool(b) => Some(*b),
            _ => None,
        })
}

fn string_list_field(args: &Value, snake: &str, camel: &str) -> Option<Vec<String>> {
    let list = args.field(snake).or_else(|| args.field(camel))?;
    match list {
        Value::List(items) => {
            let values: Vec<String> = items
                .iter()
                .map(text)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            Some(values)
        }
        _ => None,
    }
}

fn member_value(member: &ShareMember) -> Value {
    Value::record([
        ("user_id", Value::from(member.user_id.as_str())),
        ("role", Value::from(member.role.as_str())),
        ("invited_by", opt_str(&member.invited_by)),
        ("created_at", json_scalar(&member.created_at)),
    ])
}

pub(crate) fn share_value(share: &ShareSummary) -> Value {
    let members: Vec<Value> = share.members.iter().map(member_value).collect();
    Value::record([
        ("chat_id", Value::from(share.chat_id.as_str())),
        ("root_chat_id", opt_str(&share.root_chat_id)),
        ("org_id", Value::from(share.org_id.as_str())),
        ("owner_user_id", Value::from(share.owner_user_id.as_str())),
        ("host_device_id", opt_str(&share.host_device_id)),
        ("host_kind", Value::from(share.host_kind.as_str())),
        ("space_id", opt_str(&share.space_id)),
        ("repo_id", opt_str(&share.repo_id)),
        ("github_repo", opt_str(&share.github_repo)),
        ("branch", opt_str(&share.branch)),
        ("title", opt_str(&share.title)),
        ("org_role", Value::from(share.org_role.as_str())),
        ("local_terminal_opt_in", Value::Bool(share.local_terminal_opt_in)),
        ("local_write_opt_in", Value::Bool(share.local_write_opt_in)),
        ("owner_only_approvals", Value::Bool(share.owner_only_approvals)),
        ("frozen", Value::Bool(share.frozen)),
        ("acl_version", Value::from(share.acl_version as f64)),
        ("updated_at", json_scalar(&share.updated_at)),
        ("role", Value::from(share.role.as_str())),
        ("members", Value::List(members.into())),
    ])
}

fn presence_value(member: &PresenceMember) -> Value {
    Value::record([
        ("user_id", Value::from(member.user_id.as_str())),
        ("device_id", opt_str(&member.device_id)),
        ("state", Value::from(member.state.as_str())),
        ("role", opt_str(&member.role)),
        ("updated_at", json_scalar(&member.updated_at)),
    ])
}

fn comment_value(comment: &ChatComment) -> Value {
    let mentions: Vec<Value> = comment.mentions.iter().map(|m| Value::from(m.as_str())).collect();
    Value::record([
        ("seq", Value::from(comment.seq as f64)),
        ("id", Value::from(comment.id.as_str())),
        ("chat_id", Value::from(comment.chat_id.as_str())),
        ("author_user_id", Value::from(comment.author_user_id.as_str())),
        ("body", Value::from(comment.body.as_str())),
        ("reply_to_message_id", opt_str(&comment.reply_to_message_id)),
        ("mentions", Value::List(mentions.into())),
        ("created_at", json_scalar(&comment.created_at)),
        ("edited_at", json_scalar(&comment.edited_at)),
        ("deleted_at", json_scalar(&comment.deleted_at)),
    ])
}

fn map_rpc_error(error: &str) -> String {
    let outcome = engine::outcome(error);
    if outcome == "offline" || outcome == "signed_out" {
        return outcome.to_string();
    }
    let lower = error.to_ascii_lowercase();
    if lower.contains("unknown method") {
        "outdated".to_string()
    } else if lower.contains("member_spend_cap_exceeded") {
        "member_spend_cap_exceeded".to_string()
    } else if lower.contains("org_cloud_disabled") {
        "org_cloud_disabled".to_string()
    } else if lower.contains("local_vault_leases_disabled") {
        "local_vault_leases_disabled".to_string()
    } else if lower.contains("membership_revoked") {
        "membership_revoked".to_string()
    } else if lower.contains("frozen") {
        "frozen".to_string()
    } else if lower.contains("policy") {
        "policy_denied".to_string()
    } else if lower.contains("forbidden") || lower.contains("unauthorized") || lower.contains("permission") || lower.contains("not_allowed") {
        "forbidden".to_string()
    } else if lower.contains("not_found") || lower.contains("not found") {
        "not_found".to_string()
    } else if lower.contains("invalid") {
        "invalid".to_string()
    } else {
        outcome.to_string()
    }
}

fn map_fork_error(error: &str) -> String {
    let mapped = map_rpc_error(error);
    if mapped == "failed" {
        let trimmed = error.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    mapped
}

fn end_state(why: &str) -> &'static str {
    let lower = why.to_ascii_lowercase();
    if lower.contains("unknown method") {
        "unavailable"
    } else if lower.contains("not_found")
        || lower.contains("not found")
        || lower.contains("not_shared")
        || lower.contains("unshared")
    {
        "idle"
    } else if engine::outcome(why) == "offline"
        || lower.contains("disconnected")
        || lower.contains("transport")
    {
        "disconnected"
    } else {
        "failed"
    }
}

fn normalize_envelope_state(raw: Option<&str>, has_items: bool) -> Option<&'static str> {
    match raw {
        Some("loading") => Some("loading"),
        Some("ready") => Some("ready"),
        Some("disconnected") | Some("offline") => Some("disconnected"),
        Some("failed") | Some("error") => Some("failed"),
        Some("idle") => Some("idle"),
        Some("unavailable") => Some("unavailable"),
        None if has_items => Some("ready"),
        _ => None,
    }
}

struct StreamEnvelope<'a> {
    state: &'static str,
    org_id: Option<&'a str>,
    chat_id: Option<&'a str>,
    error: Option<&'a str>,
    items: Option<&'a Vec<Json>>,
}

fn parse_envelope<'a>(item: &'a Json, keys: &[&str]) -> Option<StreamEnvelope<'a>> {
    if let Some(arr) = item.as_array() {
        return Some(StreamEnvelope {
            state: "ready",
            org_id: None,
            chat_id: None,
            error: None,
            items: Some(arr),
        });
    }
    if !item.is_object() {
        return None;
    }
    let items = extract_array(item, keys);
    let state = normalize_envelope_state(item.get("state").and_then(Json::as_str), items.is_some())?;
    let org_id = item
        .get("orgId")
        .or_else(|| item.get("org_id"))
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let chat_id = item
        .get("chatId")
        .or_else(|| item.get("chat_id"))
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let error = item
        .get("error")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Some(StreamEnvelope {
        state,
        org_id,
        chat_id,
        error,
        items,
    })
}

fn parse_share_answer(answer: &Json) -> Option<ShareSummary> {
    let candidate = answer.get("share").unwrap_or(answer);
    if candidate.is_null() || !candidate.is_object() {
        return None;
    }
    let share: ShareSummary = serde_json::from_value(candidate.clone()).ok()?;
    if share.chat_id.is_empty() {
        return None;
    }
    Some(share)
}

fn parse_comment_answer(answer: &Json) -> Option<ChatComment> {
    let candidate = answer.get("comment").unwrap_or(answer);
    if candidate.is_null() || !candidate.is_object() {
        return None;
    }
    let comment: ChatComment = serde_json::from_value(candidate.clone()).ok()?;
    if comment.id.is_empty() {
        return None;
    }
    Some(comment)
}

impl Multiplayer {
    fn bump_epoch(&self) -> u64 {
        let next = self.epoch.get().wrapping_add(1);
        self.epoch.set(next);
        next
    }

    fn shares_value(&self) -> Value {
        let map = self.shares.borrow();
        let order = self.shares_order.borrow();
        let mut items = Vec::with_capacity(order.len());
        for id in order.iter() {
            if let Some(share) = map.get(id) {
                items.push(share_value(share));
            }
        }
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("shares", Value::List(items.into())),
            ("state", Value::from(*self.shares_state.borrow())),
            ("error", opt_str(&self.shares_error.borrow())),
        ])
    }

    fn presence_value(&self) -> Value {
        let active = self.active_chat.borrow();
        let items: Vec<Value> = self.presence.borrow().iter().map(presence_value).collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chat_id", active.as_deref().map_or(Value::Nil, Value::from)),
            ("members", Value::List(items.into())),
            ("state", Value::from(*self.presence_state.borrow())),
            ("error", opt_str(&self.presence_error.borrow())),
        ])
    }

    fn comments_value(&self) -> Value {
        let active = self.active_chat.borrow();
        let items: Vec<Value> = self.comments.borrow().iter().map(comment_value).collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chat_id", active.as_deref().map_or(Value::Nil, Value::from)),
            ("comments", Value::List(items.into())),
            ("state", Value::from(*self.comments_state.borrow())),
            ("error", opt_str(&self.comments_error.borrow())),
        ])
    }

    fn publish_shares(&self) {
        let value = self.shares_value();
        for (_, shared) in self.shares_shared.borrow().iter() {
            shared.set(value.clone());
        }
    }

    fn publish_presence(&self) {
        let value = self.presence_value();
        for (_, shared) in self.presence_shared.borrow().iter() {
            shared.set(value.clone());
        }
    }

    fn publish_comments(&self) {
        let value = self.comments_value();
        for (_, shared) in self.comments_shared.borrow().iter() {
            shared.set(value.clone());
        }
    }

    fn clear_active_watches(&self) {
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        self.presence.borrow_mut().clear();
        self.comments.borrow_mut().clear();
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = "idle";
        *self.comments_state.borrow_mut() = "idle";
        self.publish_presence();
        self.publish_comments();
    }

    fn reset_for_connection(&self) -> u64 {
        self.reset_for_connection_with_org(engine::get().active_org())
    }

    fn reset_for_connection_with_org(&self, org_id: Option<String>) -> u64 {
        let epoch = self.bump_epoch();
        *self.shares_watch.borrow_mut() = None;
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        self.shares_retries.set(0);
        self.active_retries.set(0);
        *self.org_id.borrow_mut() = org_id;
        self.shares.borrow_mut().clear();
        self.shares_order.borrow_mut().clear();
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "loading";
        self.presence.borrow_mut().clear();
        self.comments.borrow_mut().clear();
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = if self.active_chat.borrow().is_some() { "loading" } else { "idle" };
        *self.comments_state.borrow_mut() = if self.active_chat.borrow().is_some() { "loading" } else { "idle" };
        self.publish_shares();
        self.publish_presence();
        self.publish_comments();
        crate::chat::refresh_sessions();
        epoch
    }

    fn clear_on_unreachable(&self) {
        self.bump_epoch();
        *self.shares_watch.borrow_mut() = None;
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        if *self.shares_state.borrow() != "ready" {
            self.shares.borrow_mut().clear();
            self.shares_order.borrow_mut().clear();
        }
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "disconnected";
        self.presence.borrow_mut().clear();
        *self.presence_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = if self.active_chat.borrow().is_some() { "disconnected" } else { "idle" };
        if *self.comments_state.borrow() != "ready" {
            self.comments.borrow_mut().clear();
        }
        *self.comments_error.borrow_mut() = None;
        *self.comments_state.borrow_mut() = if self.active_chat.borrow().is_some() { "disconnected" } else { "idle" };
        self.publish_shares();
        self.publish_presence();
        self.publish_comments();
        crate::chat::refresh_sessions();
    }

    fn clear_for_sign_out(&self) {
        self.bump_epoch();
        *self.shares_watch.borrow_mut() = None;
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        self.shares_retries.set(0);
        self.active_retries.set(0);
        *self.org_id.borrow_mut() = None;
        self.shares.borrow_mut().clear();
        self.shares_order.borrow_mut().clear();
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "idle";
        self.presence.borrow_mut().clear();
        self.comments.borrow_mut().clear();
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = "idle";
        *self.comments_state.borrow_mut() = "idle";
        self.publish_shares();
        self.publish_presence();
        self.publish_comments();
        crate::chat::refresh_sessions();
    }

    fn resolve_and_check_org(&self, active_org: Option<&str>, env_org: Option<&str>) -> Option<Option<String>> {
        let known = active_org
            .map(str::to_string)
            .or_else(|| self.org_id.borrow().clone());
        if let (Some(expected), Some(actual)) = (known.as_deref(), env_org)
            && expected != actual
        {
            return None;
        }
        let resolved = known.or_else(|| env_org.map(str::to_string));
        if self.org_id.borrow().is_none()
            && let Some(org) = resolved.as_ref()
        {
            *self.org_id.borrow_mut() = Some(org.clone());
        } else if let Some(active) = active_org
            && self.org_id.borrow().as_deref() != Some(active)
        {
            *self.org_id.borrow_mut() = Some(active.to_string());
        }
        Some(resolved)
    }

    fn apply_shares_list(&self, list: Vec<ShareSummary>, expected_org: Option<&str>) {
        let mut map = HashMap::with_capacity(list.len());
        let mut order = Vec::with_capacity(list.len());
        for share in list {
            if share.chat_id.is_empty() {
                continue;
            }
            if let Some(org) = expected_org
                && !share.org_id.is_empty()
                && share.org_id != org
            {
                continue;
            }
            order.push(share.chat_id.clone());
            map.insert(share.chat_id.clone(), share);
        }
        *self.shares.borrow_mut() = map;
        *self.shares_order.borrow_mut() = order;
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "ready";
        self.shares_retries.set(0);
        self.publish_shares();
        crate::chat::refresh_sessions();
    }

    fn upsert_share(&self, share: ShareSummary) {
        if share.chat_id.is_empty() {
            return;
        }
        if let Some(org) = self.org_id.borrow().as_deref()
            && !share.org_id.is_empty()
            && share.org_id != org
        {
            return;
        }
        let id = share.chat_id.clone();
        self.shares.borrow_mut().insert(id.clone(), share);
        let mut order = self.shares_order.borrow_mut();
        if !order.iter().any(|existing| existing == &id) {
            order.insert(0, id);
        }
        drop(order);
        if *self.shares_state.borrow() == "idle" {
            *self.shares_state.borrow_mut() = "ready";
        }
        self.publish_shares();
        crate::chat::refresh_sessions();
    }

    fn remove_share(&self, chat_id: &str) {
        let removed = self.shares.borrow_mut().remove(chat_id).is_some();
        if removed {
            self.shares_order.borrow_mut().retain(|id| id != chat_id);
            self.publish_shares();
            crate::chat::refresh_sessions();
        }
    }

    fn upsert_comment(&self, comment: ChatComment) {
        if self.active_chat.borrow().as_deref() != Some(comment.chat_id.as_str()) {
            return;
        }
        let mut comments = self.comments.borrow_mut();
        if let Some(existing) = comments.iter_mut().find(|c| c.id == comment.id) {
            *existing = comment;
        } else {
            comments.push(comment);
            comments.sort_by_key(|c| c.seq);
        }
        drop(comments);
        *self.comments_error.borrow_mut() = None;
        *self.comments_state.borrow_mut() = "ready";
        self.publish_comments();
    }

    fn handle_shares_frame(&self, item: &Json, active_org: Option<&str>) {
        let Some(env) = parse_envelope(item, &["shares", "items"]) else {
            return;
        };
        let Some(expected_org) = self.resolve_and_check_org(active_org, env.org_id) else {
            return;
        };
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<ShareSummary> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ShareSummary>(v.clone()).ok())
                        .collect();
                    self.apply_shares_list(parsed, expected_org.as_deref());
                } else {
                    *self.shares_error.borrow_mut() = None;
                    *self.shares_state.borrow_mut() = "ready";
                    self.shares_retries.set(0);
                    self.publish_shares();
                    crate::chat::refresh_sessions();
                }
            }
            "loading" => {
                *self.shares_error.borrow_mut() = None;
                *self.shares_state.borrow_mut() = "loading";
                self.publish_shares();
            }
            "disconnected" => {
                *self.shares_error.borrow_mut() = env.error.map(str::to_string);
                *self.shares_state.borrow_mut() = "disconnected";
                self.publish_shares();
            }
            other => {
                *self.shares_error.borrow_mut() = env.error.map(str::to_string);
                *self.shares_state.borrow_mut() = other;
                self.publish_shares();
            }
        }
    }

    fn handle_presence_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["presence", "members", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<PresenceMember> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<PresenceMember>(v.clone()).ok())
                        .filter(|p| !p.user_id.is_empty() && p.state != "left")
                        .collect();
                    *self.presence.borrow_mut() = parsed;
                }
                *self.presence_error.borrow_mut() = None;
                *self.presence_state.borrow_mut() = "ready";
                self.active_retries.set(0);
                self.publish_presence();
            }
            "loading" => {
                *self.presence_error.borrow_mut() = None;
                *self.presence_state.borrow_mut() = "loading";
                self.publish_presence();
            }
            other => {
                self.presence.borrow_mut().clear();
                *self.presence_error.borrow_mut() = env.error.map(str::to_string);
                *self.presence_state.borrow_mut() = other;
                self.publish_presence();
            }
        }
    }

    fn handle_comments_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["comments", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let mut parsed: Vec<ChatComment> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ChatComment>(v.clone()).ok())
                        .filter(|c| !c.id.is_empty() && (c.chat_id.is_empty() || c.chat_id == chat_id))
                        .collect();
                    parsed.sort_by_key(|c| c.seq);
                    *self.comments.borrow_mut() = parsed;
                }
                *self.comments_error.borrow_mut() = None;
                *self.comments_state.borrow_mut() = "ready";
                self.active_retries.set(0);
                self.publish_comments();
            }
            "loading" => {
                *self.comments_error.borrow_mut() = None;
                *self.comments_state.borrow_mut() = "loading";
                self.publish_comments();
            }
            "disconnected" => {
                *self.comments_error.borrow_mut() = env.error.map(str::to_string);
                *self.comments_state.borrow_mut() = "disconnected";
                self.publish_comments();
            }
            other => {
                if other == "idle" {
                    self.comments.borrow_mut().clear();
                }
                *self.comments_error.borrow_mut() = env.error.map(str::to_string);
                *self.comments_state.borrow_mut() = other;
                self.publish_comments();
            }
        }
    }

    fn check_scope(
        &self,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
        share_org_id: Option<&str>,
    ) -> Result<(), String> {
        if self.epoch.get() != req_epoch {
            return Err("stale".to_string());
        }
        if req_org.as_deref() != current_org {
            return Err("stale".to_string());
        }
        if let (Some(active), Some(share_org)) = (current_org, share_org_id.filter(|s| !s.is_empty()))
            && active != share_org
        {
            return Err("stale".to_string());
        }
        Ok(())
    }

    fn apply_share_answer(
        &self,
        answer: &Json,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
    ) -> Result<Value, String> {
        self.check_scope(req_epoch, req_org, current_org, None)?;
        if let Some(share) = parse_share_answer(answer) {
            self.check_scope(req_epoch, req_org, current_org, Some(share.org_id.as_str()))?;
            let value = share_value(&share);
            self.upsert_share(share);
            Ok(Value::record([("share", value)]))
        } else {
            Ok(Value::record([("share", Value::Nil)]))
        }
    }

    fn apply_comment_answer(
        &self,
        answer: &Json,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
        fallback_ok: bool,
    ) -> Result<Value, String> {
        self.check_scope(req_epoch, req_org, current_org, None)?;
        if let Some(comment) = parse_comment_answer(answer) {
            let value = comment_value(&comment);
            self.upsert_comment(comment);
            Ok(Value::record([("comment", value)]))
        } else if fallback_ok {
            Ok(Value::record([("ok", Value::Bool(true))]))
        } else {
            Ok(Value::record([("comment", Value::Nil)]))
        }
    }

    fn watch_shares(self: &Rc<Self>, rpc: &Rpc, epoch: u64) {
        if self.epoch.get() != epoch || rpc.is_closed() {
            return;
        }
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "loading";
        self.publish_shares();

        let weak = Rc::downgrade(self);
        let ended = weak.clone();
        let watch = rpc.watch_ending(
            "WatchSharedChats",
            json!({}),
            move |item| {
                let Some(me) = weak.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_shares_frame(&item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                *me.shares_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.shares_retries.get() < MAX_SETUP_RETRIES {
                    me.shares_retries.set(me.shares_retries.get() + 1);
                    let retry = Rc::downgrade(&me);
                    engine::get().spawn(async move {
                        set_up().await;
                        let Some(me) = retry.upgrade() else { return };
                        if me.epoch.get() == epoch {
                            if let Some(rpc) = engine::get().current() {
                                me.watch_shares(&rpc, epoch);
                            }
                        }
                    });
                    return;
                }
                let next_state = end_state(&why);
                *me.shares_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.shares_state.borrow_mut() = next_state;
                me.publish_shares();
            },
        );
        *self.shares_watch.borrow_mut() = Some(watch);
    }

    fn watch_active(self: &Rc<Self>, rpc: &Rpc, chat_id: &str, epoch: u64) {
        if self.epoch.get() != epoch || rpc.is_closed() || self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        *self.watching_chat.borrow_mut() = Some(chat_id.to_string());
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = "loading";
        *self.comments_state.borrow_mut() = "loading";
        self.publish_presence();
        self.publish_comments();

        let chat = chat_id.to_string();
        let weak_p = Rc::downgrade(self);
        let ended_p = weak_p.clone();
        let chat_p = chat.clone();
        let chat_pe = chat.clone();
        let presence_watch = rpc.watch_ending(
            "WatchChatPresence",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_p.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_presence_frame(&chat_p, &item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended_p.upgrade() else { return };
                if me.epoch.get() != epoch || me.active_chat.borrow().as_deref() != Some(chat_pe.as_str()) {
                    return;
                }
                *me.presence_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.active_retries.get() < MAX_SETUP_RETRIES {
                    me.schedule_active_retry(&chat_pe, epoch);
                    return;
                }
                let next_state = end_state(&why);
                me.presence.borrow_mut().clear();
                *me.presence_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.presence_state.borrow_mut() = next_state;
                me.publish_presence();
            },
        );

        let weak_c = Rc::downgrade(self);
        let ended_c = weak_c.clone();
        let chat_c = chat.clone();
        let chat_ce = chat.clone();
        let comments_watch = rpc.watch_ending(
            "WatchChatComments",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_c.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_comments_frame(&chat_c, &item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended_c.upgrade() else { return };
                if me.epoch.get() != epoch || me.active_chat.borrow().as_deref() != Some(chat_ce.as_str()) {
                    return;
                }
                *me.comments_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.active_retries.get() < MAX_SETUP_RETRIES {
                    me.schedule_active_retry(&chat_ce, epoch);
                    return;
                }
                let next_state = end_state(&why);
                if next_state == "idle" {
                    me.comments.borrow_mut().clear();
                }
                *me.comments_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.comments_state.borrow_mut() = next_state;
                me.publish_comments();
            },
        );

        *self.presence_watch.borrow_mut() = Some(presence_watch);
        *self.comments_watch.borrow_mut() = Some(comments_watch);
    }

    fn retry_shares(self: &Rc<Self>) {
        *self.shares_watch.borrow_mut() = None;
        self.shares_retries.set(0);
        *self.shares_error.borrow_mut() = None;
        if let Some(rpc) = engine::get().current().filter(|r| !r.is_closed()) {
            self.watch_shares(&rpc, self.epoch.get());
        } else {
            *self.shares_state.borrow_mut() = if engine::get().unreachable() {
                "disconnected"
            } else {
                "loading"
            };
            self.publish_shares();
        }
    }

    fn retry_active(self: &Rc<Self>) {
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        self.active_retries.set(0);
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        let active = self.active_chat.borrow().clone();
        if let Some(chat_id) = active {
            if let Some(rpc) = engine::get().current().filter(|r| !r.is_closed()) {
                self.watch_active(&rpc, &chat_id, self.epoch.get());
            } else {
                let state = if engine::get().unreachable() {
                    "disconnected"
                } else {
                    "loading"
                };
                *self.presence_state.borrow_mut() = state;
                *self.comments_state.borrow_mut() = state;
                self.publish_presence();
                self.publish_comments();
            }
        } else {
            *self.presence_state.borrow_mut() = "idle";
            *self.comments_state.borrow_mut() = "idle";
            self.publish_presence();
            self.publish_comments();
        }
    }

    fn schedule_active_retry(self: &Rc<Self>, chat_id: &str, epoch: u64) {
        self.active_retries.set(self.active_retries.get() + 1);
        let retry = Rc::downgrade(self);
        let target = chat_id.to_string();
        engine::get().spawn(async move {
            set_up().await;
            let Some(me) = retry.upgrade() else { return };
            if me.epoch.get() != epoch || me.active_chat.borrow().as_deref() != Some(target.as_str()) {
                return;
            }
            if me.watching_chat.borrow().as_deref() == Some(target.as_str())
                && me.presence_watch.borrow().is_some()
                && me.comments_watch.borrow().is_some()
            {
                return;
            }
            if let Some(rpc) = engine::get().current() {
                me.watch_active(&rpc, &target, epoch);
            }
        });
    }

    fn set_active_chat(self: &Rc<Self>, chat_id: Option<&str>) {
        let next = chat_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        if *self.active_chat.borrow() == next {
            if let Some(id) = next.as_deref() {
                if self.presence_watch.borrow().is_none() && self.comments_watch.borrow().is_none() {
                    if let Some(rpc) = engine::get().current() {
                        self.watch_active(&rpc, id, self.epoch.get());
                    }
                }
            }
            return;
        }
        *self.active_chat.borrow_mut() = next.clone();
        self.active_retries.set(0);
        self.clear_active_watches();
        if let Some(id) = next {
            if let Some(rpc) = engine::get().current() {
                self.watch_active(&rpc, &id, self.epoch.get());
            }
        }
    }
}

pub(crate) fn share_for(chat_id: &str) -> Option<ShareSummary> {
    MULTIPLAYER.with(|m| m.shares.borrow().get(chat_id).cloned())
}

pub(crate) fn on_chat_open(chat_id: Option<&str>) {
    MULTIPLAYER.with(|m| m.set_active_chat(chat_id));
}

pub(crate) fn clear_for_sign_out() {
    MULTIPLAYER.with(|m| m.clear_for_sign_out());
}

fn chat_id_arg(args: &Value) -> Result<String, String> {
    str_field(args, "chat_id", "chatId")
        .or_else(|| {
            let direct = text(args);
            let trimmed = direct.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .ok_or_else(|| "invalid".to_string())
}

fn build_update_share_params(args: &Value, cached: Option<&ShareSummary>) -> Result<Json, String> {
    let chat_id = chat_id_arg(args)?;
    let org_role = str_field(args, "org_role", "orgRole")
        .or_else(|| cached.map(|s| s.org_role.clone()))
        .unwrap_or_else(default_org_role);
    let mut map = serde_json::Map::new();
    map.insert("chatId".into(), Json::String(chat_id));
    map.insert("orgRole".into(), Json::String(org_role));

    let opt_strings = [
        ("root_chat_id", "rootChatId", cached.and_then(|s| s.root_chat_id.clone())),
        ("host_device_id", "hostDeviceId", cached.and_then(|s| s.host_device_id.clone())),
        ("host_kind", "hostKind", cached.map(|s| s.host_kind.clone())),
        ("space_id", "spaceId", cached.and_then(|s| s.space_id.clone())),
        ("repo_id", "repoId", cached.and_then(|s| s.repo_id.clone())),
        ("github_repo", "githubRepo", cached.and_then(|s| s.github_repo.clone())),
        ("branch", "branch", cached.and_then(|s| s.branch.clone())),
        ("title", "title", cached.and_then(|s| s.title.clone())),
    ];
    for (snake, camel, fallback) in opt_strings {
        if let Some(val) = str_field(args, snake, camel).or(fallback) {
            map.insert(camel.into(), Json::String(val));
        }
    }

    let opt_bools = [
        ("local_terminal_opt_in", "localTerminalOptIn", cached.map(|s| s.local_terminal_opt_in)),
        ("local_write_opt_in", "localWriteOptIn", cached.map(|s| s.local_write_opt_in)),
        ("owner_only_approvals", "ownerOnlyApprovals", cached.map(|s| s.owner_only_approvals)),
    ];
    for (snake, camel, fallback) in opt_bools {
        if let Some(val) = bool_field(args, snake, camel).or(fallback) {
            map.insert(camel.into(), Json::Bool(val));
        }
    }

    if let Some(Value::List(items)) = args.field("members") {
        let mut members = Vec::new();
        for item in items.iter() {
            if let Some(uid) = str_field(item, "user_id", "userId") {
                let role = str_field(item, "role", "role").unwrap_or_else(default_role);
                members.push(json!({ "userId": uid, "role": role }));
            }
        }
        map.insert("members".into(), Json::Array(members));
    }

    Ok(Json::Object(map))
}

fn build_fork_chat_params(args: &Value) -> Result<Json, String> {
    let source_chat_id = str_field(args, "source_chat_id", "sourceChatId")
        .or_else(|| str_field(args, "chat_id", "chatId"))
        .ok_or_else(|| "invalid".to_string())?;
    let at_message_id = str_field(args, "at_message_id", "atMessageId");
    let title = str_field(args, "title", "title");
    let target_val = args.field("target").ok_or_else(|| "invalid".to_string())?;
    let target_kind = str_field(target_val, "kind", "kind").ok_or_else(|| "invalid".to_string())?;
    let target_json = match target_kind.as_str() {
        "local_space" | "localSpace" => {
            let space_id = str_field(target_val, "space_id", "spaceId").ok_or_else(|| "invalid".to_string())?;
            let branch = str_field(target_val, "branch", "branch");
            let create_worktree = bool_field(target_val, "create_worktree", "createWorktree").unwrap_or(false);
            json!({
                "kind": "localSpace",
                "spaceId": space_id,
                "branch": branch,
                "createWorktree": create_worktree,
            })
        }
        "cloud" => {
            let repo_url = str_field(target_val, "repo_url", "repoUrl");
            let branch = str_field(target_val, "branch", "branch");
            let scope = str_field(target_val, "scope", "scope");
            let mut obj = json!({
                "kind": "cloud",
                "repoUrl": repo_url,
                "branch": branch,
            });
            if let Some(s) = scope.filter(|s| matches!(s.as_str(), "personal" | "org")) {
                obj["scope"] = Json::from(s);
            }
            obj
        }
        _ => return Err("invalid".to_string()),
    };
    Ok(json!({
        "sourceChatId": source_chat_id,
        "atMessageId": at_message_id,
        "target": target_json,
        "title": title,
    }))
}

fn fork_result_value(answer: &Json) -> Result<Value, String> {
    let chat_id = answer
        .get("chatId")
        .or_else(|| answer.get("chat_id"))
        .and_then(Json::as_str)
        .or_else(|| answer.get("chat").and_then(|c| c.get("id")).and_then(Json::as_str))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "invalid".to_string())?;
    let chat = answer.get("chat").map_or(Value::Nil, json_scalar);
    let forked_from = answer
        .get("forkedFrom")
        .or_else(|| answer.get("forked_from"))
        .map_or(Value::Nil, json_scalar);
    let copied_messages = answer
        .get("copiedMessages")
        .or_else(|| answer.get("copied_messages"))
        .and_then(Json::as_u64)
        .unwrap_or(0) as f64;
    Ok(Value::record([
        ("chat_id", Value::from(chat_id)),
        ("chat", chat),
        ("forked_from", forked_from),
        ("copied_messages", Value::Num(copied_messages)),
    ]))
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    let mp = MULTIPLAYER.with(Rc::clone);

    let window_id = mp.next_window.get() + 1;
    mp.next_window.set(window_id);

    let shares_shared = host.shared("multiplayer.shares", mp.shares_value());
    let presence_shared = host.shared("multiplayer.presence", mp.presence_value());
    let comments_shared = host.shared("multiplayer.comments", mp.comments_value());
    mp.shares_shared.borrow_mut().push((window_id, shares_shared));
    mp.presence_shared.borrow_mut().push((window_id, presence_shared));
    mp.comments_shared.borrow_mut().push((window_id, comments_shared));

    let cleanup = mp.clone();
    cx.on_closed(move || {
        cleanup.shares_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.presence_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.comments_shared.borrow_mut().retain(|(id, _)| *id != window_id);
    });

    if !mp.installed.replace(true) {
        let weak = Rc::downgrade(&mp);
        engine::get().on_connect(move |rpc| {
            let Some(me) = weak.upgrade() else { return };
            if rpc.is_closed() {
                me.clear_on_unreachable();
                return;
            }
            let epoch = me.reset_for_connection();
            me.watch_shares(rpc, epoch);
            let active = me.active_chat.borrow().clone();
            if let Some(chat_id) = active {
                me.watch_active(rpc, &chat_id, epoch);
            }
        });

        let weak = Rc::downgrade(&mp);
        engine::get().on_unreachable(move || {
            if let Some(me) = weak.upgrade() {
                me.clear_on_unreachable();
            }
        });
    }

    let m = mp.clone();
    host.async_action("multiplayer.get_share", move |args| {
        let m = m.clone();
        let chat_id = chat_id_arg(&args);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            let chat_id = chat_id?;
            let answer = engine::get().call("GetChatShare", json!({ "chatId": chat_id })).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.update_share", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.update_share");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        let cached = str_field(&args, "chat_id", "chatId").and_then(|id| {
            m.shares
                .borrow()
                .get(&id)
                .filter(|s| req_org.as_deref().is_none_or(|o| s.org_id.is_empty() || s.org_id == o))
                .cloned()
        });
        let params = build_update_share_params(&args, cached.as_ref());
        async move {
            allowed?;
            let params = params?;
            let answer = engine::get().call("UpdateChatShare", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.unshare", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.unshare");
        let chat_id = chat_id_arg(&args);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let chat_id = chat_id?;
            let answer = engine::get()
                .call("DeleteChatShare", json!({ "chatId": chat_id }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            answer.map_err(|e| map_rpc_error(&e))?;
            m.remove_share(&chat_id);
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.add_member", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.add_member");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let user_id = str_field(&args, "user_id", "userId");
        let role = str_field(&args, "role", "role").unwrap_or_else(default_role);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(user_id)) = (chat_id, user_id) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("AddChatShareMember", json!({ "chatId": chat_id, "userId": user_id, "role": role }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.remove_member", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.remove_member");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let user_id = str_field(&args, "user_id", "userId");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(user_id)) = (chat_id, user_id) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("RemoveChatShareMember", json!({ "chatId": chat_id, "userId": user_id }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    host.async_action("multiplayer.set_presence", move |args| {
        let allowed = crate::plugins::preview::refuse("multiplayer.set_presence");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let state = str_field(&args, "state", "state");
        async move {
            allowed?;
            let (Some(chat_id), Some(state)) = (chat_id, state) else {
                return Err("invalid".to_string());
            };
            engine::get()
                .call("SetChatPresence", json!({ "chatId": chat_id, "state": state }))
                .await
                .map_err(|e| map_rpc_error(&e))?;
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.post_comment", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.post_comment");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let body = str_field(&args, "body", "body");
        let reply_to = str_field(&args, "reply_to_message_id", "replyToMessageId");
        let mentions = string_list_field(&args, "mentions", "mentions");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(body)) = (chat_id, body) else {
                return Err("invalid".to_string());
            };
            let mut params = serde_json::Map::new();
            params.insert("chatId".into(), Json::String(chat_id));
            params.insert("body".into(), Json::String(body));
            if let Some(reply_to) = reply_to {
                params.insert("replyToMessageId".into(), Json::String(reply_to));
            }
            if let Some(mentions) = mentions {
                params.insert("mentions".into(), Json::Array(mentions.into_iter().map(Json::String).collect()));
            }
            let answer = engine::get().call("PostChatComment", Json::Object(params)).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), false)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.edit_comment", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.edit_comment");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let comment_id = str_field(&args, "comment_id", "commentId");
        let body = str_field(&args, "body", "body");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(comment_id), Some(body)) = (chat_id, comment_id, body) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("EditChatComment", json!({ "chatId": chat_id, "commentId": comment_id, "body": body }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), false)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.delete_comment", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.delete_comment");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let comment_id = str_field(&args, "comment_id", "commentId");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(comment_id)) = (chat_id, comment_id) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("DeleteChatComment", json!({ "chatId": chat_id, "commentId": comment_id }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), true)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.fork_chat", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.fork_chat");
        let params = build_fork_chat_params(&args);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let params = params?;
            let answer = engine::get().call("ForkChat", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_fork_error(&e))?;
            fork_result_value(&answer)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.retry_shares", move |_| {
        let m = m.clone();
        async move {
            m.retry_shares();
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });

    let m = mp;
    host.async_action("multiplayer.retry_active", move |_| {
        let m = m.clone();
        async move {
            m.retry_active();
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_summary_parses_defaults_and_serializes_value() {
        let raw = json!({
            "chatId": "c_shared_1",
            "orgId": "org_1",
            "ownerUserId": "user_ada",
            "hostDeviceId": "dev_1",
            "hostKind": "org_cloud",
            "title": "Auth refactor",
            "orgRole": "viewer",
            "localTerminalOptIn": false,
            "localWriteOptIn": true,
            "ownerOnlyApprovals": true,
            "frozen": false,
            "aclVersion": 3,
            "updatedAt": "2026-04-01T12:00:00Z",
            "role": "driver",
            "members": [
                { "userId": "user_grace", "role": "driver", "invitedBy": "user_ada", "createdAt": 1743508800 }
            ]
        });
        let parsed: ShareSummary = serde_json::from_value(raw).expect("valid ShareSummary");
        assert_eq!(parsed.chat_id, "c_shared_1");
        assert_eq!(parsed.host_kind, "org_cloud");
        assert_eq!(parsed.org_role, "viewer");
        assert_eq!(parsed.role, "driver");
        assert_eq!(parsed.acl_version, 3);
        assert_eq!(parsed.members.len(), 1);
        assert_eq!(parsed.members[0].user_id, "user_grace");

        let val = share_value(&parsed);
        assert_eq!(val.field("chat_id").map(text).as_deref(), Some("c_shared_1"));
        assert_eq!(val.field("host_kind").map(text).as_deref(), Some("org_cloud"));
        assert_eq!(val.field("role").map(text).as_deref(), Some("driver"));
        assert_eq!(val.field("frozen"), Some(&Value::Bool(false)));
    }

    #[test]
    fn extract_array_accepts_direct_array_or_wrapped_object() {
        let direct = json!([{"chatId": "c1"}]);
        assert_eq!(extract_array(&direct, &["shares", "items"]).map(Vec::len), Some(1));

        let wrapped = json!({ "shares": [{"chatId": "c1"}, {"chatId": "c2"}] });
        assert_eq!(extract_array(&wrapped, &["shares", "items"]).map(Vec::len), Some(2));
    }

    #[test]
    fn update_share_params_preserves_cached_fields_and_requires_org_role() {
        let cached = ShareSummary {
            chat_id: "c_local_1".into(),
            root_chat_id: None,
            org_id: "org_1".into(),
            owner_user_id: "user_ada".into(),
            host_device_id: Some("mac-1".into()),
            host_kind: "local".into(),
            space_id: Some("sp_1".into()),
            repo_id: None,
            github_repo: None,
            branch: Some("main".into()),
            title: Some("Local session".into()),
            org_role: "viewer".into(),
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            acl_version: 1,
            updated_at: Json::Null,
            role: "owner".into(),
            members: Vec::new(),
        };
        let args = Value::record([
            ("chat_id", Value::from("c_local_1")),
            ("local_write_opt_in", Value::Bool(true)),
        ]);
        let params = build_update_share_params(&args, Some(&cached)).expect("params");
        assert_eq!(params["chatId"], "c_local_1");
        assert_eq!(params["orgRole"], "viewer");
        assert_eq!(params["hostKind"], "local");
        assert_eq!(params["localWriteOptIn"], true);
        assert_eq!(params["ownerOnlyApprovals"], true);
        assert!(params.get("members").is_none());
    }

    #[test]
    fn epoch_reset_clears_cached_shares_and_active_state() {
        let mp = Rc::new(Multiplayer::default());
        let share: ShareSummary = serde_json::from_value(json!({
            "chatId": "c_org_1",
            "orgId": "org_1",
            "ownerUserId": "user_ada",
            "hostKind": "org_cloud",
            "orgRole": "driver",
            "role": "driver"
        }))
        .unwrap();
        mp.upsert_share(share);
        assert_eq!(mp.shares.borrow().get("c_org_1").map(|s| s.role.as_str()), Some("driver"));

        let epoch1 = mp.reset_for_connection();
        assert_eq!(epoch1, 1);
        assert!(mp.shares.borrow().is_empty());
        assert_eq!(*mp.shares_state.borrow(), "loading");

        mp.clear_on_unreachable();
        assert_eq!(mp.epoch.get(), 2);
        assert_eq!(*mp.shares_state.borrow(), "disconnected");
    }

    #[test]
    fn envelope_state_transitions_preserve_cached_data_on_disconnected_and_clear_on_reset() {
        let mp = Rc::new(Multiplayer::default());
        *mp.active_chat.borrow_mut() = Some("c_org_1".into());

        // Loading envelope transitions cleanly
        mp.handle_shares_frame(
            &json!({ "state": "loading", "orgId": "org_1", "shares": [] }),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "loading");
        assert_eq!(mp.org_id.borrow().as_deref(), Some("org_1"));
        assert_eq!(mp.shares_value().field("org_id").map(text).as_deref(), Some("org_1"));

        // Ready envelope populates shares & comments
        mp.handle_shares_frame(
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "shares": [{
                    "chatId": "c_org_1",
                    "orgId": "org_1",
                    "ownerUserId": "user_ada",
                    "hostKind": "org_cloud",
                    "orgRole": "driver",
                    "role": "driver"
                }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "ready");
        assert_eq!(mp.shares.borrow().len(), 1);

        mp.handle_comments_frame(
            "c_org_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_org_1",
                "comments": [{ "seq": 1, "id": "n1", "chatId": "c_org_1", "authorUserId": "user_ada", "body": "Hello" }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.comments_state.borrow(), "ready");
        assert_eq!(mp.comments.borrow().len(), 1);

        mp.handle_presence_frame(
            "c_org_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_org_1",
                "presence": [{ "userId": "user_grace", "state": "viewing" }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.presence_state.borrow(), "ready");
        assert_eq!(mp.presence.borrow().len(), 1);

        // Ready -> disconnected preserves cached shares & comments, clears presence, records error
        mp.handle_shares_frame(
            &json!({ "state": "disconnected", "orgId": "org_1", "shares": [], "error": "edge stream closed" }),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "disconnected");
        assert_eq!(mp.shares.borrow().len(), 1, "cached shares preserved on disconnect");
        assert_eq!(mp.shares_value().field("error").map(text).as_deref(), Some("edge stream closed"));

        mp.handle_comments_frame(
            "c_org_1",
            &json!({ "state": "disconnected", "orgId": "org_1", "chatId": "c_org_1", "comments": [], "error": "transport offline" }),
            Some("org_1"),
        );
        assert_eq!(*mp.comments_state.borrow(), "disconnected");
        assert_eq!(mp.comments.borrow().len(), 1, "cached comments preserved on disconnect");
        assert_eq!(mp.comments_value().field("error").map(text).as_deref(), Some("transport offline"));

        // Legacy "offline" alias normalizes to "disconnected" and clears stale presence
        mp.handle_presence_frame(
            "c_org_1",
            &json!({ "state": "offline", "orgId": "org_1", "chatId": "c_org_1" }),
            Some("org_1"),
        );
        assert_eq!(*mp.presence_state.borrow(), "disconnected");
        assert!(mp.presence.borrow().is_empty());

        // Failed state carries error
        mp.handle_comments_frame(
            "c_org_1",
            &json!({ "state": "failed", "orgId": "org_1", "chatId": "c_org_1", "error": "upstream 500" }),
            Some("org_1"),
        );
        assert_eq!(*mp.comments_state.borrow(), "failed");
        assert_eq!(mp.comments_value().field("error").map(text).as_deref(), Some("upstream 500"));

        // Bare arrays remain compatible
        mp.handle_shares_frame(
            &json!([{
                "chatId": "c_bare",
                "orgId": "org_1",
                "ownerUserId": "user_ada"
            }]),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "ready");
        assert!(mp.shares.borrow().contains_key("c_bare"));

        // reset_for_connection clears cached shares & comments for new org/reconnect
        mp.reset_for_connection_with_org(Some("org_2".into()));
        assert_eq!(mp.org_id.borrow().as_deref(), Some("org_2"));
        assert!(mp.shares.borrow().is_empty());
        assert!(mp.comments.borrow().is_empty());
        assert_eq!(*mp.shares_state.borrow(), "loading");

        // end_state mappings
        assert_eq!(end_state("unknown method WatchSharedChats"), "unavailable");
        assert_eq!(end_state("chat not_found"), "idle");
        assert_eq!(end_state("session unshared"), "idle");
        assert_eq!(end_state("closed"), "disconnected");
        assert_eq!(end_state("offline"), "disconnected");
        assert_eq!(end_state("internal server error"), "failed");
    }

    #[test]
    fn cross_org_and_cross_chat_envelopes_and_payloads_are_filtered() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_1".into());

        // Cross-org share envelope is dropped completely
        mp.handle_shares_frame(
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "shares": [{ "chatId": "c_other", "orgId": "org_2", "ownerUserId": "user_bob" }]
            }),
            Some("org_1"),
        );
        assert!(mp.shares.borrow().is_empty());
        assert_eq!(*mp.shares_state.borrow(), "loading");

        // Same-org envelope drops any embedded cross-org share items
        mp.handle_shares_frame(
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "shares": [
                    { "chatId": "c_1", "orgId": "org_1", "ownerUserId": "user_ada" },
                    { "chatId": "c_leak", "orgId": "org_2", "ownerUserId": "user_bob" }
                ]
            }),
            Some("org_1"),
        );
        assert_eq!(mp.shares.borrow().len(), 1);
        assert!(mp.shares.borrow().contains_key("c_1"));
        assert!(!mp.shares.borrow().contains_key("c_leak"));

        // Cross-org and cross-chat presence/comment frames are dropped
        mp.handle_presence_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "chatId": "c_1",
                "presence": [{ "userId": "user_bob", "state": "viewing" }]
            }),
            Some("org_1"),
        );
        mp.handle_presence_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_other",
                "presence": [{ "userId": "user_bob", "state": "viewing" }]
            }),
            Some("org_1"),
        );
        assert!(mp.presence.borrow().is_empty());

        mp.handle_comments_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "chatId": "c_1",
                "comments": [{ "seq": 1, "id": "bad_org", "chatId": "c_1", "authorUserId": "user_bob", "body": "leak" }]
            }),
            Some("org_1"),
        );
        mp.handle_comments_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_other",
                "comments": [{ "seq": 1, "id": "bad_chat", "chatId": "c_other", "authorUserId": "user_bob", "body": "leak" }]
            }),
            Some("org_1"),
        );
        assert!(mp.comments.borrow().is_empty());
    }

    #[test]
    fn stale_epoch_and_cross_org_async_actions_reject_without_mutating_state() {
        let mp = Rc::new(Multiplayer::default());
        let epoch0 = mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_1".into());
        let req_org = Some("org_1".to_string());

        // Cross-org share response rejected without mutating shares
        let cross_org_share = json!({
            "share": { "chatId": "c_other", "orgId": "org_2", "ownerUserId": "user_bob" }
        });
        assert_eq!(
            mp.apply_share_answer(&cross_org_share, epoch0, &req_org, Some("org_1")),
            Err("stale".to_string())
        );
        assert!(mp.shares.borrow().is_empty());

        // Valid share mutates state
        let valid_share = json!({
            "share": { "chatId": "c_1", "orgId": "org_1", "ownerUserId": "user_ada" }
        });
        assert!(mp.apply_share_answer(&valid_share, epoch0, &req_org, Some("org_1")).is_ok());
        assert_eq!(mp.shares.borrow().len(), 1);

        // Epoch bump during in-flight action rejects share and comment mutations
        let _epoch1 = mp.reset_for_connection_with_org(Some("org_1".into()));
        assert_eq!(
            mp.apply_share_answer(&valid_share, epoch0, &req_org, Some("org_1")),
            Err("stale".to_string())
        );
        assert!(mp.shares.borrow().is_empty(), "stale action must not mutate shares");

        let comment_answer = json!({
            "comment": { "seq": 1, "id": "n1", "chatId": "c_1", "authorUserId": "user_ada", "body": "Note" }
        });
        assert_eq!(
            mp.apply_comment_answer(&comment_answer, epoch0, &req_org, Some("org_1"), false),
            Err("stale".to_string())
        );
        assert!(mp.comments.borrow().is_empty(), "stale action must not mutate comments");

        // Org change without epoch bump also rejects
        let cur_epoch = mp.epoch.get();
        assert_eq!(
            mp.check_scope(cur_epoch, &req_org, Some("org_2"), None),
            Err("stale".to_string())
        );
    }

    #[test]
    fn upsert_comment_orders_by_seq_for_active_chat() {
        let mp = Rc::new(Multiplayer::default());
        *mp.active_chat.borrow_mut() = Some("c_1".into());
        mp.upsert_comment(ChatComment {
            seq: 2,
            id: "n2".into(),
            chat_id: "c_1".into(),
            author_user_id: "user_grace".into(),
            body: "Second".into(),
            reply_to_message_id: None,
            mentions: vec!["user_ada".into()],
            created_at: Json::String("2026-04-01T12:01:00Z".into()),
            edited_at: Json::Null,
            deleted_at: Json::Null,
        });
        mp.upsert_comment(ChatComment {
            seq: 1,
            id: "n1".into(),
            chat_id: "c_1".into(),
            author_user_id: "user_ada".into(),
            body: "First".into(),
            reply_to_message_id: None,
            mentions: vec![],
            created_at: Json::String("2026-04-01T12:00:00Z".into()),
            edited_at: Json::Null,
            deleted_at: Json::Null,
        });
        let comments = mp.comments.borrow();
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].id, "n1");
        assert_eq!(comments[1].id, "n2");
    }

    #[test]
    fn fork_chat_params_accepts_snake_and_camel_case_and_emits_rpc_contract() {
        let snake_local = Value::record([
            ("source_chat_id", Value::from("c_shared_1")),
            ("at_message_id", Value::from("m_42")),
            ("title", Value::from("Forked investigation")),
            (
                "target",
                Value::record([
                    ("kind", Value::from("local_space")),
                    ("space_id", Value::from("sp_atlas")),
                    ("branch", Value::from("feat/fork")),
                    ("create_worktree", Value::Bool(true)),
                ]),
            ),
        ]);
        let params = build_fork_chat_params(&snake_local).expect("snake local params");
        assert_eq!(
            params,
            json!({
                "sourceChatId": "c_shared_1",
                "atMessageId": "m_42",
                "target": {
                    "kind": "localSpace",
                    "spaceId": "sp_atlas",
                    "branch": "feat/fork",
                    "createWorktree": true,
                },
                "title": "Forked investigation",
            })
        );

        let camel_cloud = Value::record([
            ("sourceChatId", Value::from("c_shared_2")),
            (
                "target",
                Value::record([
                    ("kind", Value::from("cloud")),
                    ("repoUrl", Value::from("https://github.com/acme/repo")),
                    ("branch", Value::from("main")),
                ]),
            ),
        ]);
        let cloud_params = build_fork_chat_params(&camel_cloud).expect("camel cloud params");
        assert_eq!(
            cloud_params,
            json!({
                "sourceChatId": "c_shared_2",
                "atMessageId": null,
                "target": {
                    "kind": "cloud",
                    "repoUrl": "https://github.com/acme/repo",
                    "branch": "main",
                },
                "title": null,
            })
        );

        let camel_local = Value::record([
            ("sourceChatId", Value::from("c_shared_3")),
            (
                "target",
                Value::record([
                    ("kind", Value::from("localSpace")),
                    ("spaceId", Value::from("sp_borealis")),
                ]),
            ),
        ]);
        let camel_local_params = build_fork_chat_params(&camel_local).expect("camel local params");
        assert_eq!(
            camel_local_params,
            json!({
                "sourceChatId": "c_shared_3",
                "atMessageId": null,
                "target": {
                    "kind": "localSpace",
                    "spaceId": "sp_borealis",
                    "branch": null,
                    "createWorktree": false,
                },
                "title": null,
            })
        );

        let missing_space = Value::record([
            ("source_chat_id", Value::from("c_shared_1")),
            ("target", Value::record([("kind", Value::from("local_space"))])),
        ]);
        assert_eq!(build_fork_chat_params(&missing_space).unwrap_err(), "invalid");

        let bad_kind = Value::record([
            ("source_chat_id", Value::from("c_shared_1")),
            ("target", Value::record([("kind", Value::from("unknown"))])),
        ]);
        assert_eq!(build_fork_chat_params(&bad_kind).unwrap_err(), "invalid");
    }

    #[test]
    fn fork_chat_result_serializes_luau_record() {
        let answer = json!({
            "chatId": "c_fork_99",
            "chat": { "id": "c_fork_99", "title": "Auth fork", "spaceId": "sp_atlas" },
            "forkedFrom": {
                "sourceChatId": "c_shared_1",
                "atMessageId": "m_42",
                "forkedAtMs": 1760000000000_i64,
                "forkedByUserId": "user_ada"
            },
            "copiedMessages": 7
        });
        let val = fork_result_value(&answer).expect("valid ForkChatResult");
        assert_eq!(val.field("chat_id").map(text).as_deref(), Some("c_fork_99"));
        assert_eq!(val.field("copied_messages").and_then(Value::as_f64), Some(7.0));
        let chat = val.field("chat").expect("chat record");
        assert_eq!(chat.field("title").map(text).as_deref(), Some("Auth fork"));
        let origin = val.field("forked_from").expect("forked_from record");
        assert_eq!(origin.field("sourceChatId").map(text).as_deref(), Some("c_shared_1"));
        assert_eq!(origin.field("atMessageId").map(text).as_deref(), Some("m_42"));
    }

    #[test]
    fn fork_chat_cloud_scope_and_m4_errors_map_cleanly() {
        let params = build_fork_chat_params(&Value::record([
            ("source_chat_id", Value::from("sh_org_1")),
            ("target", Value::record([
                ("kind", Value::from("cloud")),
                ("repo_url", Value::from("https://github.com/acme/atlas")),
                ("branch", Value::from("main")),
                ("scope", Value::from("org")),
            ])),
        ]))
        .expect("valid scoped fork");
        assert_eq!(params["target"]["kind"], "cloud");
        assert_eq!(params["target"]["scope"], "org");

        assert_eq!(map_fork_error("member_spend_cap_exceeded: over monthly cap"), "member_spend_cap_exceeded");
        assert_eq!(map_fork_error("org_cloud_disabled"), "org_cloud_disabled");
        assert_eq!(map_fork_error("membership_revoked"), "membership_revoked");
    }
}
