//! Your Linear tickets, read with a personal API key (git config
//! ot.linearKey): those assigned to you that are in a project, or in one
//! made since ot.linearSince, and are open or closed within CLOSED_FOR, with
//! the open tickets that block each, the newest comment on it, and whether
//! it has an MR. A closed one is read so its MRs, open or not yet live, stay
//! under its project.
//! Read only; the board shows them among your MRs (model::board). Also,
//! by id, the tickets of an agent's MRs (ot.agent), which aren't yours.
use crate::model::Ticket;
use serde_json::{json, Value};
use std::time::Duration;

/// A ticket's blockers are its inverse "blocks" relations. Comments come
/// a page at a time in an order the API doesn't promise, so the newest
/// of a page is picked here.
const QUERY: &str = r#"
query($filter: IssueFilter, $after: String) {
  viewer {
    assignedIssues(first: 50, after: $after, filter: $filter) {
      pageInfo { hasNextPage endCursor }
      nodes { ...ticket }
    }
  }
}"#;

const TICKET: &str = r#"
fragment ticket on Issue {
  identifier title url
  state { name type }
  project { name url }
  inverseRelations(first: 10) { nodes { type issue { identifier state { type } } } }
  comments(first: 50) { nodes { body createdAt } }
  attachments(first: 10) { nodes { url metadata } }
}"#;

/// The state types Linear counts as closed.
const CLOSED: [&str; 3] = ["completed", "canceled", "duplicate"];

/// How long a closed ticket is still read, as an ISO 8601 duration back
/// from now, which Linear's date filters take.
const CLOSED_FOR: &str = "-P4W";

pub fn tickets(key: &str, since: Option<jiff::civil::Date>) -> Result<Vec<Ticket>, String> {
    let mut project = json!({ "null": false });
    if let Some(since) = since {
        project["createdAt"] = json!({ "gt": since.to_string() });
    }
    let filter = json!({
        "project": project,
        "or": [
            { "state": { "type": { "nin": CLOSED } } },
            { "completedAt": { "gt": CLOSED_FOR } },
            { "canceledAt": { "gt": CLOSED_FOR } },
        ],
    });
    // You can hold more tickets than one page, so read every page.
    let mut tickets = Vec::new();
    let mut after = Value::Null;
    loop {
        let answer = ask(key, &format!("{QUERY}{TICKET}"), json!({ "filter": filter, "after": after }))?;
        tickets.extend(of(&answer));
        let page = &answer["data"]["viewer"]["assignedIssues"]["pageInfo"];
        if page["hasNextPage"] != true {
            return Ok(tickets);
        }
        after = page["endCursor"].clone();
    }
}

/// The tickets with these ids ("AP-1733"), in one request; an id Linear
/// doesn't know is left out.
pub fn by_id(key: &str, ids: &[String]) -> Result<Vec<Ticket>, String> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let asks: String = (0..ids.len()).map(|i| format!("t{i}: issue(id: $id{i}) {{ ...ticket }} ")).collect();
    let params: Vec<String> = (0..ids.len()).map(|i| format!("$id{i}: String!")).collect();
    let query = format!("query({}) {{ {asks}}}{TICKET}", params.join(", "));
    let vars: serde_json::Map<String, Value> = ids.iter().enumerate().map(|(i, id)| (format!("id{i}"), json!(id))).collect();
    // One unknown id fails the request, but the rest still answer.
    let answer = ask_lenient(key, &query, Value::Object(vars))?;
    Ok((0..ids.len()).filter_map(|i| answer["data"].get(format!("t{i}")).filter(|n| !n.is_null()).map(ticket)).collect())
}

fn client() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Linear's answer, or its first error.
fn ask(key: &str, query: &str, variables: Value) -> Result<Value, String> {
    let answer = ask_lenient(key, query, variables)?;
    match answer["errors"].as_array().and_then(|es| es.first()) {
        Some(e) => Err(format!("Linear: {}", e["message"].as_str().unwrap_or("refused"))),
        None => Ok(answer),
    }
}

/// Linear's answer, errors and all.
fn ask_lenient(key: &str, query: &str, variables: Value) -> Result<Value, String> {
    client()
        .post("https://api.linear.app/graphql")
        .header("Authorization", key)
        .send_json(json!({ "query": query, "variables": variables }))
        .and_then(|mut r| r.body_mut().read_json())
        .map_err(|e| format!("Linear: {e}"))
}

/// The tickets an answer names.
fn of(answer: &Value) -> Vec<Ticket> {
    let nodes = answer["data"]["viewer"]["assignedIssues"]["nodes"]
        .as_array()
        .into_iter()
        .flatten();
    nodes.map(ticket).collect()
}

fn ticket(n: &Value) -> Ticket {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let open = |state: &Value| !state["type"].as_str().is_some_and(|t| CLOSED.contains(&t));
    let blocked_by = n["inverseRelations"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["type"] == "blocks" && open(&r["issue"]["state"]))
        .map(|r| s(&r["issue"]["identifier"]))
        .collect();
    let newest = n["comments"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((seconds(c["createdAt"].as_str()?)?, s(&c["body"]))))
        .max_by_key(|(at, _)| *at);
    let (commented, comment) = newest.unwrap_or_default();
    // Linear's GitLab integration attaches each MR it sees for a ticket.
    let mrs: Vec<String> = n["attachments"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| s(&a["url"]).contains("/-/merge_requests/") && a["metadata"]["status"] != "closed")
        .map(|a| s(&a["url"]))
        .collect();
    Ticket {
        id: s(&n["identifier"]),
        title: s(&n["title"]),
        url: s(&n["url"]),
        state: s(&n["state"]["name"]),
        started: n["state"]["type"] == "started",
        closed: !open(&n["state"]),
        project: s(&n["project"]["name"]),
        project_url: s(&n["project"]["url"]),
        blocked_by,
        comment,
        commented,
        has_mr: !mrs.is_empty(),
        mrs,
    }
}

fn seconds(iso: &str) -> Option<i64> {
    iso.parse::<jiff::Timestamp>().ok().map(|t| t.as_second())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_what_linear_says_with_only_open_blockers_and_its_newest_comment() {
        let answer = json!({ "data": { "viewer": { "assignedIssues": { "nodes": [{
            "identifier": "AP-917",
            "title": "Filter parse errors by line",
            "url": "https://linear.app/acme/issue/AP-917",
            "state": { "name": "Todo", "type": "unstarted" },
            "project": { "name": "Parser migration agents" },
            "inverseRelations": { "nodes": [
                { "type": "blocks", "issue": { "identifier": "AP-899", "state": { "type": "started" } } },
                { "type": "blocks", "issue": { "identifier": "AP-896", "state": { "type": "completed" } } },
                { "type": "related", "issue": { "identifier": "AP-900", "state": { "type": "started" } } }
            ] },
            "comments": { "nodes": [
                { "body": "Pushed b927a3d.", "createdAt": "2027-01-15T10:00:00Z" },
                { "body": "Branch and worktree ready.", "createdAt": "2027-01-15T09:00:00Z" }
            ] },
            "attachments": { "nodes": [
                { "url": "https://git.example/team/app/-/merge_requests/9", "metadata": { "status": "closed" } }
            ] }
        }] } } } });
        let t = &of(&answer)[0];
        assert_eq!(
            (t.id.as_str(), t.state.as_str(), t.started),
            ("AP-917", "Todo", false)
        );
        assert_eq!(
            t.blocked_by,
            ["AP-899"],
            "a done blocker and a related ticket don't block"
        );
        assert_eq!(
            (t.comment.as_str(), t.commented),
            ("Pushed b927a3d.", 1_800_007_200)
        );
        assert!(!t.has_mr && t.mrs.is_empty(), "a closed MR is no MR");
        let mut answer = answer;
        answer["data"]["viewer"]["assignedIssues"]["nodes"][0]["attachments"]["nodes"][0]
            ["metadata"]["status"] = json!("merged");
        let t = &of(&answer)[0];
        assert!(t.has_mr);
        assert_eq!(t.mrs, ["https://git.example/team/app/-/merge_requests/9"]);
    }
}
