//! A model store can contain linked snapshots and shared shards. The only
//! movable candidate here is a sole, unlinked GGUF with complete metadata.
//! https://github.com/ggml-org/ggml/blob/master/docs/gguf.md
use super::*;

struct Header<'a>(&'a [u8]);

impl<'a> Header<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(bytes)
    }

    fn number(&mut self) -> Option<usize> {
        usize::try_from(u64::from_le_bytes(self.take(8)?.try_into().ok()?)).ok()
    }

    fn tag(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let n = self.number()?;
        self.take(n)
    }

    fn skip(&mut self, ty: u32, count: usize) -> Option<()> {
        let width = match ty {
            0 | 1 | 7 => 1usize,
            2 | 3 => 2,
            4..=6 => 4,
            10..=12 => 8,
            8 => {
                if count > self.0.len() / 8 {
                    return None;
                }
                for _ in 0..count {
                    self.string()?;
                }
                return Some(());
            }
            _ => return None,
        };
        self.take(count.checked_mul(width)?)?;
        Some(())
    }

    fn complete(&mut self) -> Option<()> {
        if self.take(4)? != b"GGUF" || !matches!(self.tag()?, 2 | 3) || self.number()? == 0 {
            return None;
        }
        let count = self.number()?;
        if !(1..=4096).contains(&count) {
            return None;
        }
        let mut seen = HashSet::new();
        for _ in 0..count {
            let key = self.string()?;
            if key.is_empty()
                || key.len() > 65535
                || key.starts_with(b"split.")
                || !seen.insert(key)
            {
                return None;
            }
            let ty = self.tag()?;
            if key == b"general.architecture" {
                if ty != 8 || self.string()?.is_empty() {
                    return None;
                }
            } else if ty == 9 {
                let element = self.tag()?;
                let len = self.number()?;
                self.skip(element, len)?;
            } else {
                self.skip(ty, 1)?;
            }
        }
        (seen.contains(b"general.architecture".as_slice()) && !self.0.is_empty()).then_some(())
    }
}

pub(in crate::recognize) fn standalone(ctx: &Context<'_>, file: &Node) -> bool {
    if file.is_dir
        || file.links != 1
        || file.bytes < 100 * MB
        || ext(&file.path) != "gguf"
        || !ctx.can_act(file)
        || name(&file.path).to_ascii_lowercase().contains("-of-")
    {
        return false;
    }
    let Some(dir) = file.path.parent() else {
        return false;
    };
    let complete = if dir == ctx.index.root {
        ctx.index.summary.skipped == 0 && ctx.index.summary.errors == 0
    } else {
        ctx.node(dir).is_some_and(|n| n.is_dir && !n.incomplete)
    };
    if !complete
        || ctx.below(dir).take(2).count() != 1
        || dir
            .ancestors()
            .take_while(|p| p.starts_with(&ctx.index.root))
            .any(|p| {
                ctx.project_marker(p)
                    || p.ends_with("huggingface/hub")
                    || p.ends_with("modelscope/hub")
                    || p.ends_with(".ollama/models")
            })
    {
        return false;
    }
    ctx.read(file, 4 << 20)
        .is_some_and(|bytes| Header(&bytes).complete().is_some())
}
