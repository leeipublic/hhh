//! Local diagnostic for an already authenticated host. The caller supplies
//! its OS-verified execution, never a process identifier from a message.
//! No transport, implicit consent, file writes or attribution of authorship.
use super::Consent;
use crate::activity::Execution;

#[derive(Clone, Copy)]
pub struct Observed {
    pub execution: Execution,
    pub generation: u64,
    pub document: u64,
    pub digest: [u8; 32],
}
#[derive(Clone, Copy)]
pub struct Signal {
    pub document: u64,
    pub digest: [u8; 32],
    pub success: bool,
    pub objects: u32,
    pub unique_meshes: u32,
}
pub struct Detail {
    pub objects: u32,
    pub unique_meshes: u32,
}
impl Consent {
    pub fn match_save(
        &mut self,
        caller: Execution,
        now: u64,
        proof: ([u8; 32], u64),
        observation: Observed,
        signal: Signal,
    ) -> Option<Detail> {
        let (token, seq, issued) = self.challenge.take()?;
        if caller != self.execution
            || caller != observation.execution
            || self.generation != observation.generation
            || !self.allowed.contains(&signal.document)
            || signal.document != observation.document
            || proof != (token, seq)
            || now.checked_sub(issued)? > 10_000
            || !signal.success
            || signal.digest == [0; 32]
            || signal.digest != observation.digest
            || signal.unique_meshes > signal.objects
        {
            return None;
        }
        self.last_end = now;
        Some(Detail {
            objects: signal.objects,
            unique_meshes: signal.unique_meshes,
        })
    }
}
