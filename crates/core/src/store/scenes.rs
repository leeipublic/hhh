//! Project-local image vault. No image enters the analysis or public record.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::Digest;

pub(super) const DDL:&str="
CREATE TABLE IF NOT EXISTS scene_settings(id INTEGER PRIMARY KEY, value BLOB NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS scene_images(tag BLOB PRIMARY KEY, image BLOB NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS scenes(id INTEGER PRIMARY KEY, version INTEGER REFERENCES versions(id), tag BLOB REFERENCES scene_images(tag), body BLOB NOT NULL) STRICT;";

pub struct ReportHistory {
    pub generation: i64,
    pub policy: Option<[u8; 32]>,
    pub rows: Vec<Value>,
    pub scenes: Vec<(Scene, Option<Vec<u8>>)>,
    pub excluded: usize,
    pub warning: bool,
}

#[derive(Serialize)]
pub struct Album {
    pub enabled: bool,
    pub items: Vec<Scene>,
    pub warning: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub struct Scene {
    pub id: i64,
    pub version: Option<i64>,
    pub favorite: bool,
    pub date: String,
    pub palette: Vec<u8>,
    pub source: String,
}
#[derive(Serialize, Deserialize)]
struct Entry {
    scene: Scene,
    original: String,
    digest: [u8; 32],
    parent: [u8; 32],
    link: [u8; 32],
    deleted: bool,
}

fn setting(db: &Connection, key: &Aes256Gcm, id: i64) -> Result<Vec<u8>> {
    let blob: Option<Vec<u8>> = db
        .query_row("SELECT value FROM scene_settings WHERE id=?", [id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(storage)?;
    blob.map(|v| unseal(key, format!("scene-setting:{id}").as_bytes(), &v))
        .unwrap_or(Ok(vec![]))
}
fn set(db: &Connection, key: &Aes256Gcm, id: i64, value: &[u8]) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO scene_settings VALUES(?,?)",
        params![
            id,
            seal(key, format!("scene-setting:{id}").as_bytes(), value)?
        ],
    )
    .map_err(storage)?;
    Ok(())
}
fn body(key: &Aes256Gcm, entry: &Entry) -> Result<Vec<u8>> {
    seal(
        key,
        format!("scene:{}", entry.scene.id).as_bytes(),
        &serde_json::to_vec(entry).map_err(|_| "invalid")?,
    )
}
fn entry(key: &Aes256Gcm, id: i64, blob: &[u8]) -> Result<Entry> {
    serde_json::from_slice(&unseal(key, format!("scene:{id}").as_bytes(), blob)?)
        .map_err(|_| "invalid")
}
fn link(e: &Entry) -> Result<[u8; 32]> {
    let bytes = serde_json::to_vec(&(
        e.parent,
        e.scene.id,
        e.scene.version,
        &e.original,
        e.digest,
        &e.scene.source,
        &e.scene.date,
    ))
    .map_err(|_| "invalid")?;
    Ok(Sha256::digest(bytes).into())
}

pub struct Picture {
    bytes: Vec<u8>,
    palette: Vec<u8>,
}
fn resize(w: u32, h: u32, data: &[u8]) -> Option<Picture> {
    downsample(w, h, 4, data)
}
fn downsample(w: u32, h: u32, channels: usize, data: &[u8]) -> Option<Picture> {
    let edge = w.max(h).max(768);
    let x = (w * 768 / edge).max(1);
    let y = (h * 768 / edge).max(1);
    let mut samples = Vec::new();
    let mut pixels = Vec::with_capacity((x * y * 4) as usize);
    for j in 0..y {
        for i in 0..x {
            let pos = (j * h / y * w + i * w / x) as usize * channels;
            if channels == 3 {
                pixels.extend_from_slice(data.get(pos..pos + 3)?);
                pixels.push(255);
                continue;
            }
            let p = data.get(pos..pos + 4)?;
            pixels.extend_from_slice(if p[3] == 0 { &[0; 4] } else { p });
        }
    }
    for j in 0..8 {
        for i in 0..8 {
            let pos = ((j * y / 8 * x + i * x / 8) * 4) as usize;
            samples.extend_from_slice(&pixels[pos..pos + 4]);
        }
    }
    let mut bytes = vec![];
    let mut enc = png::Encoder::new(&mut bytes, x, y);
    enc.set_color(png::ColorType::Rgba);
    enc.write_header().ok()?.write_image_data(&pixels).ok()?;
    Some(Picture {
        bytes,
        palette: samples,
    })
}
pub(crate) fn extract(file: &std::fs::File, format: &str) -> Option<Picture> {
    match format {
        "kra" => {
            let mut result = None;
            crate::kra::inspect(file, |w, h, channels, p| {
                result = downsample(w, h, channels, p)
            })
            .ok()?
            .composite?;
            result
        }
        "psd" => {
            crate::psd::read_psd(file).ok()?;
            let (w, h, p) = crate::reader::details::rgb_pixels(file)?;
            resize(w as u32, h as u32, &p)
        }
        _ => None,
    }
}
impl Store {
    pub fn set_capture(&mut self, on: bool) -> Result<()> {
        let mut token = vec![0; if on { 16 } else { 17 }];
        getrandom::fill(&mut token).map_err(|_| "random")?;
        let tx = self.db.transaction().map_err(storage)?;
        set(&tx, &self.cipher, 1, &token)?;
        set(&tx, &self.cipher, 2, b"")?;
        tx.commit().map_err(storage)
    }
    // A disabled setting has a distinct generation too, so a stop made
    // during a one-session opt-in invalidates even in-flight pictures.
    pub(crate) fn capture_generation(&self) -> Result<Vec<u8>> {
        setting(&self.db, &self.cipher, 1)
    }
    pub fn capture_policy(&self) -> Result<(bool, [u8; 32])> {
        let generation = self.capture_generation()?;
        Ok((generation.len() == 16, Sha256::digest(generation).into()))
    }
    pub(crate) fn capture(&self) -> Result<Option<Vec<u8>>> {
        let value = setting(&self.db, &self.cipher, 1)?;
        Ok((value.len() == 16).then_some(value))
    }
    pub(crate) fn captured(
        &mut self,
        id: i64,
        hash: &str,
        token: &[u8],
        picture: Option<Picture>,
        rescan: bool,
    ) -> Result<()> {
        if let Some(p) = picture {
            self.append_picture(
                Some((id, hash, token)),
                p,
                if rescan { "rescan" } else { "observed" },
            )
        } else if setting(&self.db, &self.cipher, 1)? == token {
            set(&self.db, &self.cipher, 2, b"unavailable")
        } else {
            Ok(())
        }
    }
    pub fn attach_scene(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > 4 * 1024 * 1024 {
            return Err("limited");
        }
        let mut decoder = png::Decoder::new_with_limits(
            std::io::Cursor::new(bytes),
            png::Limits {
                bytes: 8 * 1024 * 1024,
            },
        );
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let mut reader = decoder.read_info().map_err(|_| "invalid")?;
        let (w, h) = reader.info().size();
        if w.max(h) > 1024 || reader.info().animation_control.is_some() {
            return Err("limited");
        }
        let mut pixels = vec![0; (w * h * 4) as usize];
        let info = reader.next_frame(&mut pixels).map_err(|_| "invalid")?;
        if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
            return Err("invalid");
        }
        self.append_picture(None, resize(w, h, &pixels).ok_or("invalid")?, "attached")
    }
    fn append_picture(
        &mut self,
        version: Option<(i64, &str, &[u8])>,
        picture: Picture,
        source: &str,
    ) -> Result<()> {
        let key = &self.cipher;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if let Some((_, _, token)) = version
            && setting(&tx, key, 1)? != token
        {
            return Ok(());
        }
        let digest: [u8; 32] = Sha256::digest(&picture.bytes).into();
        let mut auth = self.path_mac.clone();
        auth.update(b"scene-image");
        auth.update(&digest);
        let tag = auth.finalize().into_bytes().to_vec();
        let id: i64 = tx
            .query_row("SELECT coalesce(max(id),0)+1 FROM scenes", [], |r| r.get(0))
            .map_err(storage)?;
        let parent = if id == 1 {
            [0; 32]
        } else {
            setting(&tx, key, 3)?.try_into().map_err(|_| "integrity")?
        };
        let scene = Scene {
            id,
            version: version.map(|v| v.0),
            favorite: false,
            date: time::OffsetDateTime::now_utc().date().to_string(),
            palette: picture.palette,
            source: source.into(),
        };
        let mut e = Entry {
            scene,
            original: version.map(|v| v.1).unwrap_or("").into(),
            digest,
            parent,
            link: [0; 32],
            deleted: false,
        };
        e.link = link(&e)?;
        tx.execute(
            "INSERT OR IGNORE INTO scene_images VALUES(?,?)",
            params![tag, seal(key, &tag, &picture.bytes)?],
        )
        .map_err(storage)?;
        tx.execute(
            "INSERT INTO scenes VALUES(?,?,?,?)",
            params![id, e.scene.version, tag, body(key, &e)?],
        )
        .map_err(storage)?;
        set(&tx, key, 3, &e.link)?;
        tx.commit().map_err(storage)
    }
    pub fn scenes(&self) -> Result<Album> {
        let mut items = Vec::new();
        let mut visible = None;
        let history = || -> Result<std::collections::HashSet<i64>> {
            Ok(self
                .rows()?
                .iter()
                .filter_map(|r| r["id"].as_i64())
                .collect::<std::collections::HashSet<_>>())
        };
        let mut stmt = self
            .db
            .prepare("SELECT id,body FROM scenes ORDER BY id")
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(r) = rows.next().map_err(storage)? {
            let e = entry(
                &self.cipher,
                r.get(0).map_err(storage)?,
                &r.get::<_, Vec<u8>>(1).map_err(storage)?,
            )?;
            if e.deleted {
                continue;
            }
            if let Some(id) = e.scene.version {
                if visible.is_none() {
                    visible = Some(history()?);
                }
                if !visible.as_ref().is_some_and(|v| v.contains(&id)) {
                    continue;
                }
            }
            items.push(e.scene);
        }
        let warning = setting(&self.db, &self.cipher, 2)?;
        Ok(Album {
            items,
            enabled: self.capture()?.is_some(),
            warning: (!warning.is_empty()).then(|| "unavailable".into()),
        })
    }
    fn image(&self, e: &Entry) -> Result<Vec<u8>> {
        let (tag, blob): (Vec<u8>, Vec<u8>) = self
            .db
            .query_row(
                "SELECT tag,image FROM scenes JOIN scene_images USING(tag) WHERE id=?",
                [e.scene.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage)?;
        let image = unseal(&self.cipher, &tag, &blob)?;
        if Sha256::digest(&image)[..] != e.digest {
            return Err("integrity");
        }
        Ok(image)
    }
    /// Read exactly the visible history and the associated album in one
    /// SQLite snapshot. Never return a corrected version's original picture.
    pub fn report_history(&self, include_images: bool) -> Result<ReportHistory> {
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        let generation = tx
            .query_row("PRAGMA data_version", [], |r| r.get(0))
            .map_err(storage)?;
        let policy = self.capture()?.map(|token| Sha256::digest(token).into());
        let rows = scoped_rows(&tx, &self.cipher, true)?;
        let count: usize = tx
            .query_row("SELECT COUNT(*) FROM versions", [], |r| {
                r.get::<_, i64>(0).map(|n| n as usize)
            })
            .map_err(storage)?;
        let excluded = count.checked_sub(rows.len()).ok_or("integrity")?;
        let visible: std::collections::BTreeSet<_> = rows
            .iter()
            .filter(|r| r["correction"].is_null())
            .filter_map(|r| r["id"].as_i64())
            .collect();
        self.verify_scenes()?;
        let album = self.scenes()?;
        let mut scenes = Vec::new();
        let mut budget = 260 * 1024 * 1024_usize;
        for item in album.items {
            if item.version.is_some_and(|id| !visible.contains(&id)) {
                continue;
            }
            let image = if include_images {
                let bytes = self.visible_picture(item.id)?;
                budget = budget.checked_sub(bytes.len()).ok_or("report_limit")?;
                Some(bytes)
            } else {
                None
            };
            scenes.push((item, image));
        }
        tx.commit().map_err(storage)?;
        Ok(ReportHistory {
            generation,
            policy,
            rows,
            scenes,
            excluded,
            warning: album.warning.is_some(),
        })
    }
    /// Use the same connection as report_history. No writer can commit
    /// between the generation check and the no-clobber publication.
    pub fn finish_report(
        &mut self,
        generation: i64,
        save: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let now: i64 = tx
            .query_row("PRAGMA data_version", [], |r| r.get(0))
            .map_err(storage)?;
        if now != generation {
            return Err("report_stale");
        }
        save()
    }
    pub fn picture(&self, id: i64) -> Result<Vec<u8>> {
        if !self.scenes()?.items.iter().any(|s| s.id == id) {
            return Err("missing");
        }
        self.visible_picture(id)
    }
    fn visible_picture(&self, id: i64) -> Result<Vec<u8>> {
        let blob: Vec<u8> = self
            .db
            .query_row("SELECT body FROM scenes WHERE id=?", [id], |r| r.get(0))
            .map_err(storage)?;
        self.image(&entry(&self.cipher, id, &blob)?)
    }
    pub fn edit_scene(&mut self, id: i64, action: &str) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let blob: Vec<u8> = tx
            .query_row("SELECT body FROM scenes WHERE id=?", [id], |r| r.get(0))
            .map_err(storage)?;
        let mut e = entry(&self.cipher, id, &blob)?;
        if e.deleted {
            return Err("missing");
        }
        match action {
            "favorite" => e.scene.favorite = !e.scene.favorite,
            "delete" => {
                e.deleted = true;
                tx.execute("DELETE FROM scene_settings WHERE id=?", [100 + id])
                    .map_err(storage)?;
                let pending = setting(&tx, &self.cipher, 4)?;
                if !pending.is_empty()
                    && serde_json::from_slice::<PendingStamp>(&pending)
                        .map_err(|_| "invalid")?
                        .members
                        .iter()
                        .any(|v| v.0 == id)
                {
                    tx.execute("DELETE FROM scene_settings WHERE id IN(4,5)", [])
                        .map_err(storage)?;
                }
                e.scene.palette.clear();
                tx.execute("UPDATE scenes SET tag=NULL WHERE id=?", [id])
                    .map_err(storage)?;
                tx.execute("DELETE FROM scene_images WHERE tag NOT IN (SELECT tag FROM scenes WHERE tag IS NOT NULL)",[]).map_err(storage)?;
            }
            _ => return Err("invalid"),
        }
        tx.execute(
            "UPDATE scenes SET body=? WHERE id=?",
            params![body(&self.cipher, &e)?, id],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)
    }
}

// Each statement below stays on the device. Neither the chain head nor its
// length is part of a Story request.
#[derive(Serialize, Deserialize)]
struct PendingStamp {
    members: Vec<(i64, [u8; 32])>,
    nonce: [u8; 32],
    imprint: [u8; 32],
    requested: i64,
}
#[derive(Serialize, Deserialize)]
struct Delivery {
    scene: i64,
    link: [u8; 32],
    digest: String,
}

pub trait TimestampProvider {
    fn request(&self, imprint: [u8; 32]) -> Result<Vec<u8>>;
    /// Verify issuer, signature, message imprint and signing time before returning UTC.
    fn verify(&self, imprint: [u8; 32], response: &[u8]) -> Result<i64>;
    fn is_test(&self) -> bool;
}
fn imprint(members: &[(i64, [u8; 32])], nonce: [u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"hhh/stamp/v1");
    hash.update(nonce);
    for (_, digest) in members {
        hash.update(digest)
    }
    hash.finalize().into()
}
impl Store {
    fn verified(&self) -> Result<Vec<(i64, [u8; 32])>> {
        let mut statement = self
            .db
            .prepare("SELECT id,body,version,tag IS NULL FROM scenes ORDER BY id")
            .map_err(storage)?;
        let mut cursor = statement.query([]).map_err(storage)?;
        let mut parent = [0; 32];
        let mut next = 1;
        let mut members = Vec::new();
        while let Some(row) = cursor.next().map_err(storage)? {
            let id: i64 = row.get(0).map_err(storage)?;
            let e = entry(
                &self.cipher,
                id,
                &row.get::<_, Vec<u8>>(1).map_err(storage)?,
            )?;
            if id != next
                || e.scene.id != id
                || parent != e.parent
                || link(&e)? != e.link
                || row.get::<_, Option<i64>>(2).map_err(storage)? != e.scene.version
                || row.get::<_, bool>(3).map_err(storage)? != e.deleted
            {
                return Err("integrity");
            }
            if let Some(v) = e.scene.version {
                let mut lookup = self
                    .db
                    .prepare("SELECT id,previous,payload FROM versions WHERE id=?")
                    .map_err(storage)?;
                let mut values = lookup.query([v]).map_err(storage)?;
                if version(
                    &self.cipher,
                    values.next().map_err(storage)?.ok_or("integrity")?,
                )?
                .1
                .hash
                    != e.original
                {
                    return Err("integrity");
                }
            }
            if !e.deleted {
                self.image(&e)?;
                members.push((id, e.link));
            }
            parent = e.link;
            next += 1;
        }
        let head = setting(&self.db, &self.cipher, 3)?;
        if !(next == 1 && head.is_empty()) && head != parent {
            return Err("integrity");
        }
        Ok(members)
    }
    pub fn verify_scenes(&self) -> Result<()> {
        self.verified().map(|_| ())
    }
    fn selected_members(&self, ids: &[i64]) -> Result<Vec<(i64, [u8; 32])>> {
        let album = self.scenes()?;
        let all = self.verified()?;
        if ids.is_empty() || ids.len() > 12 {
            return Err("invalid");
        }
        let mut output = vec![];
        for id in ids {
            if !album.items.iter().any(|s| s.id == *id) {
                return Err("missing");
            }
            let item = all.iter().find(|(n, _)| n == id).ok_or("missing")?;
            if output.contains(item) {
                return Err("invalid");
            }
            output.push(*item);
        }
        Ok(output)
    }
    pub fn queue_stamp(&mut self, ids: &[i64]) -> Result<()> {
        let members = self.selected_members(ids)?;
        let mut nonce = [0; 32];
        getrandom::fill(&mut nonce).map_err(|_| "random")?;
        let pending = PendingStamp {
            imprint: imprint(&members, nonce),
            members,
            nonce,
            requested: time::OffsetDateTime::now_utc().unix_timestamp(),
        };
        let tx = self.db.transaction().map_err(storage)?;
        set(
            &tx,
            &self.cipher,
            4,
            &serde_json::to_vec(&pending).map_err(|_| "invalid")?,
        )?;
        set(&tx, &self.cipher, 5, &[])?;
        tx.commit().map_err(storage)
    }
    fn pending_stamp(&self) -> Result<PendingStamp> {
        let pending: PendingStamp = serde_json::from_slice(&setting(&self.db, &self.cipher, 4)?)
            .map_err(|_| "not_queued")?;
        let ids = pending.members.iter().map(|x| x.0).collect::<Vec<_>>();
        if self.selected_members(&ids)? != pending.members
            || imprint(&pending.members, pending.nonce) != pending.imprint
        {
            return Err("integrity");
        }
        Ok(pending)
    }
    pub fn submit_stamp(&mut self, provider: &impl TimestampProvider) -> Result<()> {
        let p = self.pending_stamp()?;
        let response = provider.request(p.imprint)?;
        if response.len() > 65536 {
            return Err("limited");
        }
        provider.verify(p.imprint, &response)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let current: PendingStamp =
            serde_json::from_slice(&setting(&tx, &self.cipher, 4)?).map_err(|_| "not_queued")?;
        if current.imprint != p.imprint {
            return Err("stale");
        }
        let receipt = serde_json::to_vec(&(provider.is_test(), response)).map_err(|_| "invalid")?;
        set(&tx, &self.cipher, 5, &receipt)?;
        tx.commit().map_err(storage)
    }
    pub fn check_member(&self, id: i64, provider: &impl TimestampProvider) -> Result<(i64, bool)> {
        let p = self.pending_stamp()?;
        if !p.members.iter().any(|(n, _)| *n == id) {
            return Err("not_included");
        }
        let (test, bytes): (bool, Vec<u8>) =
            serde_json::from_slice(&setting(&self.db, &self.cipher, 5)?).map_err(|_| "pending")?;
        if provider.is_test() != test {
            return Err("invalid_issuer");
        }
        Ok((provider.verify(p.imprint, &bytes)?, test))
    }
    pub fn evidence(&self) -> Result<Value> {
        self.verify_scenes()?;
        let pending = setting(&self.db, &self.cipher, 4)?;
        if pending.is_empty() {
            return Ok(json!({"queued":false}));
        }
        let p = self.pending_stamp()?;
        Ok(
            json!({"queued":true,"requested":p.requested,"selected":p.members.iter().map(|m|m.0).collect::<Vec<_>>() }),
        )
    }
    pub fn cancel_stamp(&mut self) -> Result<()> {
        let tx = self.db.transaction().map_err(storage)?;
        set(&tx, &self.cipher, 4, &[])?;
        set(&tx, &self.cipher, 5, &[])?;
        tx.commit().map_err(storage)
    }
    pub fn delivery(&self, id: i64, digest: String, save: bool) -> Result<bool> {
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid");
        }
        let link = self.selected_members(&[id])?[0].1;
        let slot = 100 + id;
        if save {
            set(
                &self.db,
                &self.cipher,
                slot,
                &serde_json::to_vec(&Delivery {
                    scene: id,
                    link,
                    digest,
                })
                .map_err(|_| "invalid")?,
            )?;
            Ok(true)
        } else {
            let record: Delivery = serde_json::from_slice(&setting(&self.db, &self.cipher, slot)?)
                .map_err(|_| "no_delivery")?;
            if record.scene != id || record.link != link {
                return Err("integrity");
            }
            Ok(record.digest == digest)
        }
    }
}

#[cfg(test)]
mod evidence_tests {
    use super::*;
    struct Fixture(bool);
    impl TimestampProvider for Fixture {
        fn request(&self, imprint: [u8; 32]) -> Result<Vec<u8>> {
            let mut receipt = mac(&[7; 32], &imprint);
            if self.0 {
                receipt[0] ^= 1
            }
            Ok(receipt.to_vec())
        }
        fn verify(&self, imprint: [u8; 32], response: &[u8]) -> Result<i64> {
            if mac(&[7; 32], &imprint) != response {
                return Err("bad_response");
            }
            Ok(123)
        }
        fn is_test(&self) -> bool {
            true
        }
    }
    #[test]
    fn failed_scene_write_preserves_earlier_image_and_history() {
        let root = tempfile::tempdir().unwrap();
        let mut s = Store::open(&root.path().join("history"), root.path(), [8; 32]).unwrap();
        let png = resize(1, 1, &[1, 2, 3, 255]).unwrap().bytes;
        s.attach_scene(&png).unwrap();
        s.attach_scene(&png).unwrap();
        let count = || {
            s.db.query_row("SELECT count(*) FROM scene_images", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(count(), 1);
        let pages =
            s.db.query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))
                .unwrap();
        s.db.pragma_update(None, "max_page_count", pages).unwrap();
        let mut noise = vec![0; 256 * 256 * 4];
        getrandom::fill(&mut noise).unwrap();
        let large = resize(256, 256, &noise).unwrap();
        assert!(s.attach_scene(&large.bytes).is_err());
        assert_eq!(s.scenes().unwrap().items.len(), 2);
        s.edit_scene(1, "delete").unwrap();
        assert_eq!(s.picture(2).unwrap(), png);
        s.verify_scenes().unwrap();
    }
    #[test]
    fn stamp_is_opt_in_bound_to_members_and_never_real() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let db = root.join("history");
        let mut s = Store::open(&db, root, [8; 32]).unwrap();
        let png = resize(1, 1, &[4, 3, 2, 255]).unwrap().bytes;
        for _ in 0..3 {
            s.attach_scene(&png).unwrap()
        }
        assert_eq!(s.submit_stamp(&Fixture(false)), Err("not_queued"));
        s.queue_stamp(&[1, 3]).unwrap();
        drop(s);
        let mut s = Store::open(&db, root, [8; 32]).unwrap();
        assert_eq!(s.submit_stamp(&Fixture(true)), Err("bad_response"));
        assert_eq!(s.check_member(1, &Fixture(false)), Err("pending"));
        s.submit_stamp(&Fixture(false)).unwrap();
        assert_eq!(s.check_member(1, &Fixture(false)), Ok((123, true)));
        assert_eq!(s.check_member(2, &Fixture(false)), Err("not_included"));
        assert!(s.delivery(1, "a".repeat(64), true).unwrap());
        assert!(s.delivery(1, "a".repeat(64), false).unwrap());
        assert!(!s.delivery(1, "b".repeat(64), false).unwrap());
        s.edit_scene(2, "delete").unwrap();
        s.verify_scenes().unwrap();
        s.db.execute_batch("SAVEPOINT change; UPDATE scene_images SET image=zeroblob(64);")
            .unwrap();
        assert!(s.verify_scenes().is_err());
        s.db.execute_batch("ROLLBACK TO change; UPDATE scenes SET body=(SELECT body FROM scenes WHERE id=3) WHERE id=1;").unwrap();
        assert!(s.verify_scenes().is_err());
        s.db.execute_batch("ROLLBACK TO change; DELETE FROM scenes WHERE id=3;")
            .unwrap();
        assert_eq!(s.verify_scenes(), Err("integrity"));
    }
}
