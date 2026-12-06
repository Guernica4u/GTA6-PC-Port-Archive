//! Mesh output linking: after [`crate::emit::mesh_link`] drops outputs from
//! a mesh program's signatures, the stores that name them are renumbered to
//! the outputs' new places, and the stores to what was dropped are left out.

use super::{Module, Op};

type Why = &'static str;

impl Module {
    /// Renumbers the mesh output stores after outputs were dropped from the
    /// signatures (`vertices`/`prims`: old id -> new id and column count, or
    /// `None` if dropped) and removes the stores to what was dropped. Nothing
    /// changes on an error.
    pub fn link_signature_ops(
        &mut self,
        vertices: &[Option<(u32, u8)>],
        prims: &[Option<(u32, u8)>],
    ) -> Result<(), Why> {
        // First decide, without changing anything: (instruction, new id or removal).
        let mut plan = Vec::new();
        for (id, inst) in self.insts.iter().enumerate() {
            let Op::Call(f, args) = &inst.op else { continue };
            let name = &self.funcs[*f as usize].name;
            let name = name.strip_prefix("dx.op.").unwrap_or(name);
            let map = if name.starts_with("storeVertexOutput") {
                vertices
            } else if name.starts_with("storePrimitiveOutput") {
                prims
            } else {
                continue;
            };
            let old = args.get(1).and_then(|&v| self.int_value(v)).ok_or("mesh output id is not a constant")?;
            let column = args.get(3).and_then(|&v| self.int_value(v)).ok_or("mesh output column is not a constant")?;
            let entry = usize::try_from(old).ok().and_then(|old| map.get(old)).ok_or("mesh output id outside its signature")?;
            plan.push(match *entry {
                Some((new, width)) if column < i64::from(width) => (id, Some(new)),
                _ => (id, None),
            });
        }
        // Then apply it.
        let mut removed = vec![false; self.insts.len()];
        for (id, new) in plan {
            match new {
                Some(new) => {
                    let new = self.i32(new);
                    if let Op::Call(_, args) = &mut self.insts[id].op {
                        args[1] = new;
                    }
                }
                None => removed[id] = true,
            }
        }
        for block in &mut self.blocks {
            block.body.retain(|&id| !removed[id as usize]);
        }
        Ok(())
    }
}
