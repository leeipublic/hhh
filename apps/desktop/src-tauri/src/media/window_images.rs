//! Stills are committed in one SQLite transaction. Both the PNG and its
//! provenance enter the WAL already sealed. There is no media blob for
//! older versions' video recovery or export to discover.
use super::*;
use crate::media::gate::Gate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
pub struct ImageStamp {
    pub stream: String,
    pub track: i64,
    pub generation: u64,
    pub seq: u64,
    pub pts: i64,
    pub at: i64,
    pub scope: u64,
}

#[derive(Serialize)]
pub struct WindowImage {
    pub id: String,
    pub at: i64,
    pub bytes: u64,
}

impl Store {
    pub(super) fn init_images(&self) -> Result<()> {
        self.db
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS window_image(
            id TEXT PRIMARY KEY, work TEXT NOT NULL, stream TEXT NOT NULL,
            seq INTEGER NOT NULL, stamp BLOB NOT NULL, png BLOB NOT NULL,
            UNIQUE(stream,seq));
            CREATE INDEX IF NOT EXISTS window_image_work ON window_image(work);",
            )
            .map_err(db)
    }

    fn image_aad(&self, id: &str, work: &str, stream: &str, seq: u64) -> Vec<u8> {
        self.row_aad(
            "window_capture",
            &[
                id.as_bytes(),
                work.as_bytes(),
                stream.as_bytes(),
                &seq.to_le_bytes(),
            ]
            .concat(),
        )
    }

    #[cfg(test)]
    pub fn keep_image(
        &mut self,
        work: &str,
        info: &ImageStamp,
        png: &[u8],
        gate: &Gate,
    ) -> Result<bool> {
        self.write_image(work, info, png, gate, None)
    }

    pub fn write_image(
        &mut self,
        work: &str,
        info: &ImageStamp,
        png: &[u8],
        gate: &Gate,
        stream: Option<&crate::media::capture::Stream>,
    ) -> Result<bool> {
        if !gate.is_open() || !gate.keeps(info.generation, info.pts) {
            return Err("stale");
        }
        if png.len() > 4 * 1024 * 1024 || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err("invalid");
        }
        let digest: [u8; 32] = Sha256::digest(png).into();
        let last=self.db.query_row("SELECT id,seq,stamp FROM window_image WHERE stream=?1 AND work=?2 ORDER BY seq DESC LIMIT 1",
            params![info.stream,work],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)? as u64,r.get::<_,Vec<u8>>(2)?))).optional().map_err(db)?;
        if let Some((id, seq, stamp)) = last {
            let aad = self.image_aad(&id, work, &info.stream, seq);
            let (previous, hash): (ImageStamp, [u8; 32]) =
                serde_json::from_slice(&unseal(&self.image_cipher, &aad, &stamp)?)
                    .map_err(|_| "corrupt")?;
            if hash == digest {
                return Ok(false);
            }
            if seq >= info.seq || previous.pts >= info.pts {
                return Err("invalid");
            }
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let mut aad = self.image_aad(&id, work, &info.stream, info.seq);
        let data = serde_json::to_vec(&(info, digest)).map_err(|_| "invalid")?;
        let stamp = seal(&self.image_cipher, &aad, &data)?;
        aad.extend_from_slice(&stamp);
        let png = seal(&self.image_cipher, &aad, png)?;
        let _reservation = self.reserve((stamp.len() + png.len()) as u64)?;
        let tx = self.db.transaction().map_err(db)?;
        tx.execute(
            "INSERT INTO window_image(id,work,stream,seq,stamp,png) VALUES(?1,?2,?3,?4,?5,?6)",
            params![id, work, info.stream, info.seq as i64, stamp, png],
        )
        .map_err(db)?;
        if !gate.is_open() || !gate.keeps(info.generation, info.pts) {
            return Err("stale");
        }
        let commit = || tx.commit().map_err(db);
        if let Some(stream) = stream {
            stream.commit_pending(info.pts, commit)?
        } else {
            commit()?
        }
        Ok(true)
    }

    pub fn images(&self, work: Option<&str>) -> Result<Vec<WindowImage>> {
        let mut stmt=self.db.prepare("SELECT id,work,stream,seq,stamp,length(png) FROM window_image WHERE ?1 IS NULL OR work=?1 ORDER BY rowid DESC").map_err(db)?;
        let mut rows = stmt.query([work]).map_err(db)?;
        let mut items = vec![];
        while let Some(row) = rows.next().map_err(db)? {
            let id: String = row.get(0).map_err(db)?;
            let aad = self.image_aad(
                &id,
                &row.get::<_, String>(1).map_err(db)?,
                &row.get::<_, String>(2).map_err(db)?,
                row.get::<_, i64>(3).map_err(db)? as u64,
            );
            let stamp: Vec<u8> = row.get(4).map_err(db)?;
            let (info, _): (ImageStamp, [u8; 32]) =
                serde_json::from_slice(&unseal(&self.image_cipher, &aad, &stamp)?)
                    .map_err(|_| "corrupt")?;
            items.push(WindowImage {
                id,
                at: info.at,
                bytes: row.get::<_, i64>(5).map_err(db)? as u64 + stamp.len() as u64,
            });
        }
        items.sort_by_key(|item| std::cmp::Reverse(item.at));
        Ok(items)
    }

    pub fn image(&self, id: &str, work: Option<&str>) -> Result<Vec<u8>> {
        let (session,stream,seq,stamp,png):(String,String,u64,Vec<u8>,Vec<u8>)=self.db.query_row(
            "SELECT work,stream,seq,stamp,png FROM window_image WHERE id=?1 AND (?2 IS NULL OR work=?2)",
            params![id,work],|r|Ok((r.get(0)?,r.get(1)?,r.get::<_,i64>(2)? as u64,r.get(3)?,r.get(4)?))).optional().map_err(db)?.ok_or("unknown")?;
        let mut aad = self.image_aad(id, &session, &stream, seq);
        aad.extend_from_slice(&stamp);
        unseal(&self.image_cipher, &aad, &png)
    }

    pub fn delete_image(&mut self, id: &str, work: Option<&str>) -> Result<()> {
        if self
            .db
            .execute(
                "DELETE FROM window_image WHERE id=?1 AND (?2 IS NULL OR work=?2)",
                params![id, work],
            )
            .map_err(db)?
            != 1
        {
            return Err("unknown");
        }
        Ok(())
    }
}
