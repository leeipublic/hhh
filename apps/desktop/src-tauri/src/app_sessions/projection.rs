#[cfg(hhh_online)] #[rustfmt::skip] #[path = "../online/session_apps.rs"] mod online_ext;
use super::{consent::Consent, store::Record};
use crate::Result;
use serde_json::{Value, json};
pub(crate) fn safe_name(name: &str, id: u32) -> String {
    display_name(name, id, crate::shell::language())
}

fn display_name(name: &str, id: u32, language: &str) -> String {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 100
        || name.contains(['/', '\\', ':', '@'])
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        crate::shell::native_text(language, "native.unidentifiedApp")
            .expect("validated app label")
            .replace("{id}", &id.to_string())
    } else {
        name.into()
    }
}
pub fn project(record: &Record) -> Result<Value> {
    let s = &record.summary;
    let mut apps = vec![];
    let mut running = 0;
    let mut foreground = 0;
    if s.apps.keys().any(|id| !record.products.contains_key(id)) {
        return Err("damaged");
    }
    // A last-point observation can be real even when no duration was confirmed.
    for (id, p) in &record.products {
        let empty = hhh_core::app_session::Row::default();
        let row = s.apps.get(id).unwrap_or(&empty);
        // This projection is part of the stable export payload. Its original
        // anonymous label must not change with the viewer's display language.
        let mut name = display_name(&p.name, *id, "ko");
        if p.product.is_none()
            && record
                .products
                .values()
                .filter(|x| x.name == p.name)
                .count()
                > 1
        {
            name.push_str(&format!(" ({id})"));
        }
        apps.push(json!({"id":id,"name":name,"product":p.product,"category":p.category,"running":row.running,"foreground":row.foreground}));
        if row.running.is_empty() {
            apps.last_mut().ok_or("invalid")?["durationUnknown"] = json!(true);
        }
        running += row.running.len();
        foreground += row.foreground.len();
    }
    Ok(
        json!({"schema":"app-session/1","scope":record.scope,"catalogRevision":record.revision,"observedUntilMs":s.end,"endKnown":!record.interrupted,"apps":apps,"gaps":s.gaps,
"counts":{"apps":apps.len(),"running":running,"foreground":foreground,"gaps":s.gaps.len()}}),
    )
}
impl Consent {
    pub fn list(&self, project_id: &str, row: Option<i64>, before: Option<&str>) -> Result<Value> {
        let mut list = vec![];
        if let Some(s) = &self.store {
            let ids = s.ids("sealed")?;
            // Empty cursor starts the local history. Publication pickers retain their original contract.
            let start = match before {
                Some(key) if !key.is_empty() => {
                    ids.iter().position(|id| id == key).ok_or("invalid")? + 1
                }
                _ => 0,
            };
            for id in ids.into_iter().skip(start) {
                if before.is_some() && list.len() >= 12 {
                    break;
                }
                let r = s.verified(&id)?;
                if r.project == project_id && row.is_none_or(|key| r.links.contains_key(&key)) {
                    if before.is_none() {
                        list.push(json!({"id":id,"end":r.summary.end,"startedAt":r.started_at,"interrupted":r.interrupted,"links":r.links}));
                        continue;
                    }
                    let mut apps: Vec<_> = r
                        .products
                        .iter()
                        .map(|(&k, p)| {
                            let duration = r.summary.apps.get(&k).map_or(0, |a| {
                                a.foreground
                                    .iter()
                                    .map(|(s, e)| e.saturating_sub(*s))
                                    .sum::<u64>()
                            });
                            (std::cmp::Reverse(duration), k, p)
                        })
                        .collect();
                    apps.sort_by_key(|v| v.0);
                    let top = apps.iter().take(3).map(|(_,k,p)| {
                        json!({
                            "name":safe_name(&p.name,*k),
                            "iconKey":r.icons.get(k).and_then(|v|crate::native_icons::local_key(v))
                        })
                    }).collect::<Vec<_>>();
                    list.push(json!({
                        "id":id, "count":apps.len(), "top":top, "legacy":r.icons.is_empty(),
                        "reason":r.summary.gaps.first().map(|g|g.reason),
                        "end":r.summary.end,"startedAt":r.started_at,
                        "interrupted":r.interrupted,"links":r.links
                    }));
                }
            }
        }
        Ok(Value::Array(list))
    }
    pub fn preview(&self, id: &str, project_id: &str, row: Option<i64>) -> Result<Value> {
        let r = self.store.as_ref().ok_or("storage")?.verified(id)?;
        if r.project != project_id || row.is_some_and(|key| !r.links.contains_key(&key)) {
            return Err("invalid");
        }
        let payload = project(&r)?;
        let mut view = json!({"payload":payload});
        view["startedAt"] = json!(r.started_at);
        view["active"] = json!(r.active);
        view["icons"] = json!(
            r.icons
                .iter()
                .map(|(&id, v)| (id, crate::native_icons::local_key(v)))
                .collect::<std::collections::BTreeMap<_, _>>()
        );
        Ok(view)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_fallback_labels_do_not_translate_real_product_names() {
        assert_eq!(display_name("a/b", 7, "ko"), "식별 불가 앱 7");
        assert_eq!(display_name("a/b", 7, "en"), "Unidentified app 7");
        assert_eq!(display_name("Sketch", 7, "ko"), "Sketch");
    }
    #[test]
    fn private_data_stays_local() {
        let mut r = Record {
            project: "secret".into(),
            ..Record::default()
        };
        r.summary.apps.entry(1).or_default().running.push((0, 10));
        assert!(project(&r).is_err());
        r.products.insert(
            1,
            super::super::store::Product {
                name: "/home/secret".into(),
                category: "unknown".into(),
                product: None,
            },
        );
        r.icons.insert(1, "secret.bundle".into());
        let p = project(&r).unwrap();
        assert!(!p.to_string().contains("secret"));
        assert_eq!(p["counts"]["apps"], 1);
    }
}
