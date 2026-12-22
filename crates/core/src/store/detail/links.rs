//! Confirmed edges between local snapshots. Never alter version lineage.
use super::*;
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize)]
struct Link {
    from: i64,
    target: i64,
    kind: String,
}
const DOMAIN: &str = "recording-links:1";
impl Store {
    pub fn recording_links(
        &mut self,
        from: i64,
        action: &str,
        target: Option<i64>,
    ) -> Result<Value> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let grant = read_grant(&tx, &self.cipher)?;
        let scope = crate::scope::Scope::new(&grant.path, &grant.exclusions)?;
        if grant.identity != Some(scope.root_identity()?) {
            return Err("root_changed");
        }
        let rows = read_rows(&tx, &self.cipher)?;
        let mut paths = BTreeMap::new();
        for row in &rows {
            if !row["epoch"].is_number() {
                continue;
            }
            let name = row
                .get("currentRelative")
                .unwrap_or(&row["relative"])
                .as_str()
                .ok_or("invalid")?;
            if scope.approved(&grant.path.join(name)).is_ok()
                && scope
                    .approved(&grant.path.join(row["relative"].as_str().ok_or("invalid")?))
                    .is_ok()
            {
                paths.insert(
                    row["id"].as_i64().ok_or("invalid")?,
                    crate::scope::relative_key(Path::new(name))?,
                );
            }
        }
        let path = |i: i64| paths.get(&i).ok_or("invalid_link");
        let start = path(from)?;
        let data: Option<Vec<u8>> = tx
            .query_row(
                "SELECT payload FROM recording_links WHERE id=1 AND length(payload)<=524288",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?;
        let mut links: Vec<Link> = data
            .map(|d| read(&self.cipher, DOMAIN, &d))
            .transpose()?
            .unwrap_or_default();
        links.retain(|l| paths.contains_key(&l.from) && paths.contains_key(&l.target));
        if action != "list" {
            let target = target.ok_or("invalid_link")?;
            let dest = path(target)?;
            if action == "unlink" {
                links.retain(|l| l.from != from || l.target != target);
            } else {
                if !matches!(action, "variant_of" | "export_of" | "uses") || links.len() >= 4096 {
                    return Err("invalid_link");
                }
                let mut graph = BTreeMap::<_, Vec<_>>::new();
                for l in &links {
                    let (a, b) = (path(l.from)?, path(l.target)?);
                    if a == start && b == dest {
                        return Err("duplicate");
                    }
                    graph.entry(a).or_default().push(b);
                }
                let mut seen = BTreeSet::new();
                let mut work = vec![dest];
                while let Some(node) = work.pop() {
                    if node == start {
                        return Err("cycle");
                    }
                    if seen.insert(node)
                        && let Some(next) = graph.get(node)
                    {
                        work.extend(next);
                    }
                }
                links.push(Link {
                    from,
                    target,
                    kind: action.into(),
                });
            }
            tx.execute(
                "INSERT OR REPLACE INTO recording_links VALUES(1,?)",
                [encode(&self.cipher, DOMAIN, &links)?],
            )
            .map_err(storage)?;
        }
        let result = Value::Array(
            links
                .iter()
                .filter(|l| l.from == from)
                .map(|l| json!({"target":l.target,"kind":l.kind}))
                .collect(),
        );
        tx.commit().map_err(storage)?;
        Ok(result)
    }
}
