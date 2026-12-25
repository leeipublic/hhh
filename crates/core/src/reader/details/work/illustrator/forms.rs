//! Form XObjects are drawing instructions only when invoked from a page.
//! Count each invocation, isolate its graphics state and share decoding limits.
use super::*;

pub(super) struct Forms<'b, 'a> {
    objects: &'b Objects<'a>,
    active: BTreeSet<usize>,
    calls: usize,
    encoded: usize,
    pub(super) remaining: usize,
}

impl<'b, 'a> Forms<'b, 'a> {
    pub(super) fn new(objects: &'b Objects<'a>) -> Self {
        Self {
            objects,
            active: BTreeSet::new(),
            calls: 4096,
            encoded: 16 << 20,
            remaining: 16 << 20,
        }
    }

    fn dictionary(&mut self, raw: &'a [u8]) -> Option<Dict<'a>> {
        if raw.starts_with(b"<<") {
            self.encoded = self.encoded.checked_sub(raw.len())?;
            Tokens(raw).dict()
        } else {
            let id = Tokens(raw).reference()?;
            self.encoded = self
                .encoded
                .checked_sub(self.objects.full.get(&id)?.0.len())?;
            dictionary(self.objects, id)
        }
    }

    pub(super) fn xobjects(&mut self, resources: &'a [u8]) -> Option<Dict<'a>> {
        let d = self.dictionary(resources)?;
        self.dictionary(d.get(b"XObject".as_slice())?)
    }

    pub(super) fn paint(
        &mut self,
        target: &[u8],
        mut state: State,
        page: u32,
        out: &mut Measurements,
    ) -> Option<()> {
        let id = Tokens(target).reference()?;
        if self.objects.images.contains(&id) {
            return Some(());
        }
        self.calls = self.calls.checked_sub(1)?;
        if self.active.len() >= 16 || !self.active.insert(id) {
            return None;
        }
        let mut obj = *self.objects.full.get(&id)?;
        // Bound repeated decoding even for streams with tiny output.
        self.encoded = self.encoded.checked_sub(obj.0.len())?;
        let d = obj.dict()?;
        if *d.get(b"Subtype".as_slice())? != b"/Form"
            || d.get(b"Type".as_slice()).is_some_and(|&t| t != b"/XObject")
            || d.contains_key(b"Ref".as_slice())
        {
            return None;
        }
        numbers(d.get(b"BBox".as_slice())?, 4)?;
        if let Some(m) = d.get(b"Matrix".as_slice()) {
            let token = operation(&numbers(m, 6)?, b"cm");
            state.matrix = hash([state.matrix, token].concat());
        }
        let mut bytes = Vec::new();
        decode(obj, &d, &mut bytes, self.remaining)?;
        self.remaining = self.remaining.checked_sub(bytes.len())?;
        operations(
            &bytes,
            page,
            out,
            state,
            d.get(b"Resources".as_slice()).copied(),
            self,
        )?;
        self.active.remove(&id);
        Some(())
    }
}

fn numbers(raw: &[u8], n: usize) -> Option<Vec<&[u8]>> {
    let mut tokens = Tokens(raw.strip_prefix(b"[")?.strip_suffix(b"]")?);
    let mut result = Vec::new();
    for _ in 0..n {
        let v = tokens.token(0)?;
        if !finite(v) {
            return None;
        }
        result.push(v);
    }
    tokens.skip();
    tokens.0.is_empty().then_some(result)
}
