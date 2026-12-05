use crate::ShaderError;

use crate::native::GeometryIo as GeometryPsv;

/// Reads the GS-specific fields of PSVRuntimeInfo1 or later. The Xbox
/// container's metadata remains the authority for topology and vertex limits;
/// no triangle/strip defaults are inferred here.
pub(super) fn parse_psv(part: &[u8]) -> Result<GeometryPsv, ShaderError> {
    let size = crate::dxbc::u32_at(part, 0)? as usize;
    let info = part
        .get(4..)
        .and_then(|p| p.get(..size))
        .ok_or(ShaderError::Malformed(
            "truncated geometry PSV runtime info",
        ))?;
    if info.len() < 28 {
        return Err(ShaderError::Malformed(
            "geometry PSV runtime info is too old",
        ));
    }
    if info[24] != 2 {
        return Err(ShaderError::Malformed(
            "PSV does not describe a geometry shader",
        ));
    }
    if info[12] > 1 {
        return Err(ShaderError::Malformed("invalid geometry PSV position flag"));
    }
    let max_vertices = crate::dxbc::u16_at(info, 26)?;
    if max_vertices == 0 {
        return Err(ShaderError::Malformed(
            "geometry PSV has no output vertices",
        ));
    }
    Ok(GeometryPsv {
        input_primitive: crate::dxbc::u32_at(info, 0)?,
        output_topology: crate::dxbc::u32_at(info, 4)?,
        stream_mask: crate::dxbc::u32_at(info, 8)?,
        writes_position: info[12] != 0,
        max_vertices,
        native_layout: None,
    })
}

/// Attach container-level GS properties to an already decoded native program.
/// A geometry program without valid metadata is refused, never defaulted.
pub(super) fn attach(
    native: &mut crate::NativeProgram,
    container: &crate::Container<'_>,
) -> Result<(), ShaderError> {
    if native.stage == crate::HwStage::Gs {
        let psv = container
            .part(crate::FourCC::PSV0)
            .ok_or(ShaderError::Malformed("geometry shader has no PSV0"))?;
        let layout = match &native.io {
            crate::native::StageIo::Gs(gs) => gs.native_layout,
            _ => None,
        }
        .ok_or(ShaderError::Malformed(
            "geometry native output layout missing",
        ))?;
        let mut gs = parse_psv(psv.data)?;
        gs.native_layout = Some(layout);
        native.io = crate::native::StageIo::Gs(gs);
        // PSV exposes the primitive, topology and max vertices but does not
        // carry the GS instance count. Until the Xbox native metadata is
        // decoded, the DXIL emitter uses one instance; say so once per run.
        static INSTANCE_NOTICE: std::sync::Once = std::sync::Once::new();
        INSTANCE_NOTICE.call_once(|| eprintln!("victory-shader: Xbox GS instance count is not available in PSV; assuming one instance"));
    }
    Ok(())
}

/// A component of a primitive input read from the guest ES→GS ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct InputWord {
    pub vertex: u8,
    pub element: usize,
    pub column: u8,
}

/// A guest GS output-ring write to one host output component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OutputWord {
    pub element: usize,
    pub column: u8,
    pub source: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GeometryOp {
    Read { dst: u8, words: Vec<InputWord> },
    Write(Vec<OutputWord>),
    Emit,
    EmitCut,
    Cut,
    Done,
}

#[derive(Debug, Clone)]
pub(super) struct GeometryPlan {
    pub ops: std::collections::BTreeMap<usize, GeometryOp>,
    pub input_stride: u32,
    pub system_load_offset: usize,
    pub ring_setup_offsets: Vec<usize>,
}

/// Prove each LDS input address is exactly one packed ES vertex offset,
/// multiplied by four. A concrete test address alone cannot prove this:
/// an unrelated constant could happen to equal the simulated offset.
fn prove_input_addresses(
    program: &crate::ir::Program,
) -> Result<std::collections::BTreeMap<usize, u8>, ShaderError> {
    use crate::gfx10::{Fields, Operand};
    use crate::ir::Reg;
    use std::collections::{BTreeMap, HashMap};
    // -1 and -2 are constant zero and one; 0..95 are bits of v0, v1 and v4.
    // GFX10 packs vertices 0/1, 2/3, and 4/5 in those VGPRs; v2/v3
    // carry primitive and invocation data, not more vertex offsets.
    type Bits = [i8; 32];
    fn constant(x: u32) -> Bits {
        std::array::from_fn(|i| if x >> i & 1 == 0 { -1 } else { -2 })
    }
    fn word(x: Bits, sel: u8) -> Option<Bits> {
        match sel {
            4 => Some(std::array::from_fn(|i| if i < 16 { x[i] } else { -1 })),
            5 => Some(std::array::from_fn(|i| if i < 16 { x[i + 16] } else { -1 })),
            6 => Some(x),
            _ => None,
        }
    }
    let mut bits: HashMap<Reg, Bits> = HashMap::new();
    bits.insert(Reg::V(0), std::array::from_fn(|i| i as i8));
    bits.insert(Reg::V(1), std::array::from_fn(|i| (i + 32) as i8));
    bits.insert(Reg::V(4), std::array::from_fn(|i| (i + 64) as i8));
    let expected = |vertex: u8| -> Bits {
        let start = ((vertex / 2) * 32 + (vertex % 2) * 16) as i8;
        std::array::from_fn(|i| {
            if (2..18).contains(&i) {
                start + (i - 2) as i8
            } else {
                -1
            }
        })
    };
    let mut out = BTreeMap::new();
    for inst in &program.blocks[0].insts {
        let at = inst.machine.offset;
        if let Fields::Ds { addr, .. } = &inst.fields {
            if inst.name().starts_with("ds_read") {
                let Some(Operand::Vector { reg, dwords: 1 }) = addr else {
                    return Err(ShaderError::Unsupported {
                        offset: at,
                        what: "geometry input address operand",
                    });
                };
                let value = bits.get(&Reg::V(*reg)).ok_or(ShaderError::Unsupported {
                    offset: at,
                    what: "unproven geometry input address bits",
                })?;
                let vertex =
                    (0..6)
                        .find(|&v| *value == expected(v))
                        .ok_or(ShaderError::Unsupported {
                            offset: at,
                            what: "geometry input address is not a packed vertex offset",
                        })?;
                out.insert(at, vertex);
            }
        }
        let opbits = |op: Operand| -> Option<Bits> {
            match op {
                Operand::Vector { reg, dwords: 1 } => bits.get(&Reg::V(reg)).copied(),
                Operand::Scalar { code, dwords: 1 } => bits.get(&Reg::S(code)).copied(),
                Operand::Const(c) => crate::resource::inline(c).map(constant),
                Operand::Literal(x) => Some(constant(x)),
                _ => None,
            }
        };
        let mut result = None;
        match &inst.fields {
            Fields::Sop {
                dst: Some(Operand::Scalar { code, dwords: 1 }),
                src,
                ..
            } if inst.name() == "s_mov_b32" && src.len() == 1 => {
                result = opbits(src[0]).map(|v| (Reg::S(*code), v))
            }
            Fields::Valu(v)
                if inst.name() == "v_mov_b32"
                    && v.src.len() == 1
                    && v.neg == 0
                    && v.abs == 0
                    && v.neg_hi == 0
                    && v.opsel == 0
                    && v.opsel_hi == 0
                    && !v.clamp
                    && v.omod == 0
                    && v.dpp.is_none()
                    && v.sdwa.is_none() =>
            {
                if let Some(Operand::Vector { reg, dwords: 1 }) = v.dst {
                    result = opbits(v.src[0]).map(|value| (Reg::V(reg), value));
                }
            }
            Fields::Valu(v)
                if matches!(inst.name(), "v_lshlrev_b32" | "v_lshrrev_b32" | "v_and_b32")
                    && v.src.len() == 2
                    && v.neg == 0
                    && v.abs == 0
                    && v.neg_hi == 0
                    && v.opsel == 0
                    && v.opsel_hi == 0
                    && !v.clamp
                    && v.omod == 0
                    && v.dpp.is_none() =>
            {
                if let Some(Operand::Vector { reg, dwords: 1 }) = v.dst {
                    let mut a = opbits(v.src[0]);
                    let mut b = opbits(v.src[1]);
                    if let Some(sw) = v.sdwa {
                        if sw.dst_sel != 6 || sw.sext != 0 {
                            a = None;
                            b = None;
                        } else {
                            a = a.and_then(|x| word(x, sw.src_sel[0]));
                            b = b.and_then(|x| word(x, sw.src_sel[1]));
                        }
                    }
                    if let (Some(a), Some(b)) = (a, b) {
                        let value = if inst.name() == "v_and_b32" {
                            Some(std::array::from_fn(|i| match (a[i], b[i]) {
                                (-1, _) | (_, -1) => -1,
                                (-2, x) | (x, -2) => x,
                                (x, y) if x == y => x,
                                _ => -3,
                            }))
                        } else if a.iter().all(|x| matches!(x, -1 | -2)) {
                            let n = a
                                .iter()
                                .enumerate()
                                .fold(0u32, |v, (i, x)| v | (u32::from(*x == -2) << i))
                                & 31;
                            Some(std::array::from_fn(|i| {
                                if inst.name() == "v_lshrrev_b32" {
                                    if i + (n as usize) < 32 {
                                        b[i + n as usize]
                                    } else {
                                        -1
                                    }
                                } else if i >= n as usize {
                                    b[i - n as usize]
                                } else {
                                    -1
                                }
                            }))
                        } else {
                            None
                        };
                        result = value.map(|v| (Reg::V(reg), v));
                    }
                }
            }
            _ => {}
        }
        for &(reg, _) in &inst.writes {
            bits.remove(&reg);
        }
        if let Some((reg, value)) = result {
            bits.insert(reg, value);
        }
    }
    Ok(out)
}

/// Form a proof-only straight-line view of a CFG with exactly one acyclic
/// path. The actual program keeps its blocks for ordinary DXIL lowering.
/// Conditional edges, joins, phis, loops and unreachable blocks are refused.
#[cfg(test)]
pub(super) fn linearize(program: &crate::ir::Program) -> Result<crate::ir::Program, ShaderError> {
    use crate::ir::Exit;
    let refuse = || ShaderError::Unsupported {
        offset: 0,
        what: "geometry control flow is not a single unconditional path",
    };
    if program.blocks.is_empty() {
        return Err(refuse());
    }
    let mut seen = vec![false; program.blocks.len()];
    let mut current = 0usize;
    let mut previous = None;
    let mut insts = Vec::new();
    loop {
        let block = program.blocks.get(current).ok_or_else(refuse)?;
        if seen[current] || !block.phis.is_empty() {
            return Err(refuse());
        }
        if match previous {
            None => !block.preds.is_empty(),
            Some(p) => block.preds.as_slice() != [p],
        } {
            return Err(refuse());
        }
        seen[current] = true;
        let end = if matches!(block.exit, Exit::Jump(_))
            && block.insts.last().is_some_and(|i| i.name() == "s_branch")
        {
            block.insts.len() - 1
        } else {
            block.insts.len()
        };
        insts.extend_from_slice(&block.insts[..end]);
        match block.exit {
            Exit::Jump(next) => {
                previous = Some(current);
                current = next;
            }
            Exit::End => break,
            Exit::Branch { .. } | Exit::Indirect => return Err(refuse()),
        }
    }
    if seen.iter().any(|x| !*x) {
        return Err(refuse());
    }
    let mut out = program.clone();
    out.blocks = vec![crate::ir::Block {
        offset: program.blocks[0].offset,
        preds: Vec::new(),
        phis: Vec::new(),
        insts,
        exit: Exit::End,
    }];
    Ok(out)
}

/// Enumerate bounded acyclic GS paths. Branch predicates are checked after
/// each path's ring-setup removal has been established.
fn control_paths(program: &crate::ir::Program) -> Result<Vec<Vec<usize>>, ShaderError> {
    let refuse = || ShaderError::Unsupported {
        offset: 0,
        what: "geometry control flow is cyclic, indirect, unreachable, or too complex",
    };
    fn walk(
        program: &crate::ir::Program,
        at: usize,
        active: &mut [bool],
        reached: &mut [bool],
        path: &mut Vec<usize>,
        paths: &mut Vec<Vec<usize>>,
    ) -> Result<(), ShaderError> {
        use crate::ir::Exit;
        let fail = || ShaderError::Unsupported {
            offset: 0,
            what: "geometry control flow is cyclic, indirect, unreachable, or too complex",
        };
        let block = program.blocks.get(at).ok_or_else(fail)?;
        if active[at] || path.len() >= 256 || paths.len() >= 32 {
            return Err(fail());
        }
        active[at] = true;
        reached[at] = true;
        path.push(at);
        match block.exit {
            Exit::End => paths.push(path.clone()),
            Exit::Jump(next) => walk(program, next, active, reached, path, paths)?,
            Exit::Branch { taken, not_taken } => {
                if !block
                    .insts
                    .last()
                    .is_some_and(|i| matches!(i.name(), "s_cbranch_scc0" | "s_cbranch_scc1"))
                {
                    return Err(fail());
                }
                walk(program, taken, active, reached, path, paths)?;
                if not_taken != taken {
                    walk(program, not_taken, active, reached, path, paths)?;
                }
            }
            Exit::Indirect => return Err(fail()),
        }
        path.pop();
        active[at] = false;
        Ok(())
    }
    if program.blocks.is_empty() || !program.blocks[0].preds.is_empty() {
        return Err(refuse());
    }
    let mut active = vec![false; program.blocks.len()];
    let mut reached = vec![false; program.blocks.len()];
    let mut paths = Vec::new();
    walk(
        program,
        0,
        &mut active,
        &mut reached,
        &mut Vec::new(),
        &mut paths,
    )?;
    if reached.iter().any(|x| !*x) {
        return Err(refuse());
    }
    Ok(paths)
}

/// Resolve each phi to the predecessor taken by this path, then form the
/// single-block proof view. Branch instructions stay in the real program.
fn path_view(
    program: &crate::ir::Program,
    path: &[usize],
) -> Result<crate::ir::Program, ShaderError> {
    use crate::ir::{Exit, Value};
    use std::collections::HashMap;
    let refuse = || ShaderError::Unsupported {
        offset: 0,
        what: "geometry path has invalid SSA predecessors",
    };
    fn resolve(mut v: Value, aliases: &HashMap<Value, Value>) -> Option<Value> {
        for _ in 0..=aliases.len() {
            match aliases.get(&v) {
                Some(&next) if next != v => v = next,
                Some(_) => return None,
                None => return Some(v),
            }
        }
        None
    }
    let mut aliases = HashMap::new();
    let mut insts = Vec::new();
    for (step, &index) in path.iter().enumerate() {
        let block = program.blocks.get(index).ok_or_else(refuse)?;
        if step == 0 && !block.phis.is_empty() {
            return Err(refuse());
        }
        if step > 0 {
            let pred = path[step - 1];
            let mut found = block.preds.iter().enumerate().filter(|(_, p)| **p == pred);
            let k = found.next().ok_or_else(refuse)?.0;
            if found.next().is_some() {
                return Err(refuse());
            }
            for phi in &block.phis {
                if phi.args.len() != block.preds.len() {
                    return Err(refuse());
                }
                let value = resolve(phi.args[k], &aliases).ok_or_else(refuse)?;
                aliases.insert(phi.value, value);
            }
        }
        let end = if matches!(block.exit, Exit::Jump(_) | Exit::Branch { .. })
            && block.insts.last().is_some_and(|i| {
                matches!(i.name(), "s_branch" | "s_cbranch_scc0" | "s_cbranch_scc1")
            }) {
            block.insts.len() - 1
        } else {
            block.insts.len()
        };
        for mut inst in block.insts[..end].iter().cloned() {
            for (_, value) in &mut inst.reads {
                *value = resolve(*value, &aliases).ok_or_else(refuse)?;
            }
            insts.push(inst);
        }
    }
    let mut out = program.clone();
    out.blocks = vec![crate::ir::Block {
        offset: program.blocks[0].offset,
        preds: Vec::new(),
        phis: Vec::new(),
        insts,
        exit: Exit::End,
    }];
    Ok(out)
}

/// A scalar branch must be independent of lane masks, vector values and
/// everything stripped from the guest GS ABI. SGPR root values and scalar
/// operations/loads derived from them are uniform for the host draw.
fn prove_uniform_branches(
    program: &crate::ir::Program,
    native: &crate::NativeProgram,
    removed: &std::collections::HashSet<usize>,
) -> Result<(), ShaderError> {
    use crate::gfx10::Fields;
    use crate::ir::{Exit, Reg, Value};
    use std::collections::{HashMap, HashSet};
    let defs: HashMap<Value, &crate::ir::Inst> = program
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .flat_map(|i| i.writes.iter().map(move |(_, v)| (*v, i)))
        .collect();
    let phis: HashMap<Value, &crate::ir::Phi> = program
        .blocks
        .iter()
        .flat_map(|b| &b.phis)
        .map(|p| (p.value, p))
        .collect();
    let inputs: HashMap<Value, Reg> = program.inputs.iter().map(|&(r, v)| (v, r)).collect();
    fn uniform(
        v: Value,
        program: &crate::ir::Program,
        native: &crate::NativeProgram,
        defs: &HashMap<Value, &crate::ir::Inst>,
        phis: &HashMap<Value, &crate::ir::Phi>,
        inputs: &HashMap<Value, Reg>,
        removed: &HashSet<usize>,
        active: &mut HashSet<Value>,
        memo: &mut HashMap<Value, bool>,
    ) -> bool {
        if let Some(&result) = memo.get(&v) {
            return result;
        }
        if active.len() >= 256 || !active.insert(v) {
            return false;
        }
        let result = if let Some(reg) = inputs.get(&v) {
            match *reg {
                // s8/s9 are the console driver's internal GS ring table
                // in the ABI this translator proves, even if metadata
                // ambiguously assigns those registers to a root parameter.
                Reg::S(n) if n < 106 && !matches!(n, 8 | 9) => native.layout.iter().any(|r| {
                    let first = u32::from(r.user_data) + 8;
                    u32::from(n) >= first
                        && u32::from(n) < first.saturating_add(r.sgprs)
                        && matches!(
                            r.root,
                            crate::RootType::Constants
                                | crate::RootType::Table
                                | crate::RootType::Descriptor
                        )
                }),
                _ => false,
            }
        } else if let Some(phi) = phis.get(&v) {
            !phi.args.is_empty()
                && phi.args.iter().all(|&a| {
                    uniform(
                        a, program, native, defs, phis, inputs, removed, active, memo,
                    )
                })
        } else if let Some(i) = defs.get(&v) {
            let name = i.name();
            let scalar = match &i.fields {
                Fields::Sop { .. } => [
                    "s_mov",
                    "s_add",
                    "s_sub",
                    "s_and",
                    "s_or",
                    "s_xor",
                    "s_lshl",
                    "s_lshr",
                    "s_ashr",
                    "s_bfe",
                    "s_cmp",
                    "s_cselect",
                    "s_min",
                    "s_max",
                    "s_mul",
                    "s_not",
                ]
                .iter()
                .any(|p| name.starts_with(p)),
                Fields::Smem { .. } => {
                    name.starts_with("s_load_dword") || name.starts_with("s_buffer_load_dword")
                }
                _ => false,
            };
            scalar
                && !removed.contains(&i.machine.offset)
                && i.reads.iter().all(|&(reg, arg)| {
                    if matches!(reg, Reg::V(_) | Reg::S(106 | 107 | 124..=127)) {
                        return false;
                    }
                    uniform(
                        arg, program, native, defs, phis, inputs, removed, active, memo,
                    )
                })
        } else {
            false
        };
        active.remove(&v);
        memo.insert(v, result);
        result
    }
    let mut memo = HashMap::new();
    for block in &program.blocks {
        if !matches!(block.exit, Exit::Branch { .. }) {
            continue;
        }
        let i = block.insts.last().ok_or(ShaderError::Unsupported {
            offset: block.offset,
            what: "geometry branch has no condition",
        })?;
        let condition = i.read(Reg::Scc).ok_or(ShaderError::Unsupported {
            offset: i.machine.offset,
            what: "geometry branch has no scalar condition",
        })?;
        if !uniform(
            condition,
            program,
            native,
            &defs,
            &phis,
            &inputs,
            removed,
            &mut HashSet::new(),
            &mut memo,
        ) {
            return Err(ShaderError::Unsupported {
                offset: i.machine.offset,
                what: "geometry branch condition is not proven uniform and independent of hardware ABI",
            });
        }
    }
    Ok(())
}

/// Prove every possible acyclic path, normalize the common ABI setup and
/// merge only identical per-instruction geometry operations.
pub(super) fn prepare(
    container: &crate::Container<'_>,
    native: &crate::NativeProgram,
    program: &crate::ir::Program,
) -> Result<(crate::NativeProgram, GeometryPlan), ShaderError> {
    let paths = control_paths(program)?;
    let mut combined: Option<GeometryPlan> = None;
    let mut normalized: Option<crate::NativeProgram> = None;
    for path in &paths {
        let proof = path_view(program, path)?;
        let plan = analyze(container, native, &proof)?;
        let mut candidate = native.clone();
        normalize(&mut candidate, &proof, &plan)?;
        if let Some(prior) = &normalized {
            if prior.code != candidate.code {
                return Err(ShaderError::Unsupported {
                    offset: 0,
                    what: "geometry paths require different ABI normalization",
                });
            }
        } else {
            normalized = Some(candidate);
        }
        if let Some(out) = &mut combined {
            if out.input_stride != plan.input_stride
                || out.system_load_offset != plan.system_load_offset
                || out.ring_setup_offsets != plan.ring_setup_offsets
            {
                return Err(ShaderError::Unsupported {
                    offset: 0,
                    what: "geometry paths disagree on the output-ring ABI",
                });
            }
            for (at, op) in plan.ops {
                if out.ops.get(&at).is_some_and(|old| *old != op) {
                    return Err(ShaderError::Unsupported {
                        offset: at,
                        what: "geometry instruction has path-dependent meaning",
                    });
                }
                out.ops.insert(at, op);
            }
        } else {
            combined = Some(plan);
        }
    }
    let normalized = normalized.ok_or(ShaderError::Unsupported {
        offset: 0,
        what: "geometry has no execution path",
    })?;
    let plan = combined.ok_or(ShaderError::Unsupported {
        offset: 0,
        what: "geometry has no execution plan",
    })?;
    let mut removed = std::collections::HashSet::new();
    for inst in program.blocks.iter().flat_map(|b| &b.insts) {
        let at = inst.machine.offset;
        let end = at
            .checked_add(inst.machine.words.len() * 4)
            .ok_or(ShaderError::Malformed("geometry instruction span"))?;
        let before = native
            .code
            .get(at..end)
            .ok_or(ShaderError::Malformed("geometry instruction span"))?;
        let after = normalized
            .code
            .get(at..end)
            .ok_or(ShaderError::Malformed("geometry instruction span"))?;
        if before != after {
            removed.insert(at);
        }
    }
    prove_uniform_branches(program, native, &removed)?;
    Ok((normalized, plan))
}

// E+0x280 may describe invocation or stream count. Its meaning is not
// established, so accept only the value observed in the real GS corpus.
fn check_candidate_e280(value: u32) -> Result<(), ShaderError> {
    if value != 1 {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "unrecognized geometry FSSM E+0x280 value",
        });
    }
    Ok(())
}

/// Analyze the guest geometry ABI before lowering it. Unknown patterns must
/// remain unsupported rather than silently reading or writing the wrong data.
pub(super) fn analyze(
    container: &crate::Container<'_>,
    native: &crate::NativeProgram,
    program: &crate::ir::Program,
) -> Result<GeometryPlan, ShaderError> {
    use crate::gfx10::{Fields, Operand};
    use crate::ir::{Exit, Reg};
    use std::collections::{BTreeMap, BTreeSet};
    let refuse = |offset, what| ShaderError::Unsupported { offset, what };
    let crate::native::StageIo::Gs(info) = native.io else {
        return Err(refuse(0, "geometry stage metadata"));
    };
    if native.stage != crate::HwStage::Gs
        || !native.wave64
        || !matches!(info.input_primitive, 1 | 2 | 3 | 6 | 7)
        || !matches!(info.output_topology, 1 | 3 | 5)
        || info.stream_mask != 1
        || info.max_vertices == 0
    {
        return Err(refuse(0, "geometry topology, stream, or vertex count"));
    }
    let input_vertices = match info.input_primitive {
        1 => 1,
        2 => 2,
        3 => 3,
        6 => 4,
        7 => 6,
        _ => unreachable!(),
    };
    if program.blocks.len() != 1
        || program.blocks[0].exit != Exit::End
        || !program.blocks[0].phis.is_empty()
    {
        return Err(refuse(0, "geometry control flow"));
    }
    // The merged-ES/GS hardware prologue initializes EXEC from the number
    // of active GS lanes. Every host GS invocation is active on entry.
    let words = [
        0x9400ff03u32,
        0x00080008,
        0x92fe8000,
        0xbf06c000,
        0x85fe7ec1,
    ];
    if words
        .iter()
        .enumerate()
        .any(|(i, &w)| crate::dxbc::u32_at(&native.code, 0x1c + 4 * i) != Ok(w))
    {
        return Err(refuse(0, "geometry merged-wave prologue"));
    }
    if program.blocks[0].insts.iter().any(|i| {
        i.machine.offset >= 0x30 && i.writes.iter().any(|(r, _)| matches!(r, Reg::S(126 | 127)))
    }) {
        return Err(refuse(
            0,
            "geometry changes EXEC after the merged-wave prologue",
        ));
    }
    let sig = |tag| -> Result<Vec<super::container::SigElement>, ShaderError> {
        super::signature(
            container
                .part(tag)
                .ok_or(ShaderError::Malformed("geometry signature missing"))?
                .data,
        )
    };
    let inputs = sig(crate::FourCC::ISG1)?;
    let outputs = sig(crate::FourCC::OSG1)?;
    if info.writes_position != outputs.iter().any(|e| e.kind == 3) {
        return Err(refuse(
            0,
            "geometry position flag disagrees with the output signature",
        ));
    }
    let scalars = outputs.iter().map(|e| u32::from(e.cols)).sum::<u32>();
    if scalars == 0 || scalars.saturating_mul(u32::from(info.max_vertices)) > 1024 {
        return Err(refuse(0, "geometry output exceeds the host scalar limit"));
    }
    if inputs
        .iter()
        .chain(&outputs)
        .any(|s| s.row.is_none() || s.half || !matches!(s.comp, 4 | 5 | 9))
    {
        return Err(refuse(0, "geometry signature packing"));
    }
    let rows = |s: &[super::container::SigElement]| -> Option<u32> {
        s.iter()
            .map(|e| e.row)
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .max()
            .map(|r| r + 1)
    };
    let input_stride = rows(&inputs)
        .and_then(|r| r.checked_mul(16))
        .filter(|&n| n != 0 && n <= 4096)
        .ok_or(refuse(0, "geometry input stride"))?;
    let output_stride = rows(&outputs)
        .and_then(|r| r.checked_mul(4))
        .filter(|&n| n != 0 && n <= 256)
        .ok_or(refuse(0, "geometry output stride"))?;
    let layout = info
        .native_layout
        .ok_or(refuse(0, "geometry native output layout missing"))?;
    check_candidate_e280(layout.candidate_e280)?;
    if layout.max_vertices != u32::from(info.max_vertices)
        || layout.vertex_dwords != output_stride
        || layout.primitive_dwords != output_stride * u32::from(info.max_vertices)
    {
        return Err(refuse(
            0,
            "geometry native output layout disagrees with PSV or signature",
        ));
    }
    let lookup = |sig: &[super::container::SigElement], row: u32, channel: u8| {
        sig.iter().enumerate().find_map(|(id, e)| {
            (e.row == Some(row) && channel >= e.col && channel < e.col + e.cols)
                .then(|| (id, channel - e.col))
        })
    };
    let proven_inputs = prove_input_addresses(program)?;
    let mut ops = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let expected: BTreeSet<_> = outputs
        .iter()
        .enumerate()
        .flat_map(|(i, e)| (0..e.cols).map(move |col| (i, col)))
        .collect();
    let mut emitted = 0u16;
    let mut strip_vertices = 0u16;
    let mut done = false;
    let mut ring_base = None;
    for inst in &program.blocks[0].insts {
        let at = inst.machine.offset;
        let name = inst.name();
        match &inst.fields {
            Fields::Ds {
                dst,
                addr,
                data,
                offset0,
                offset1,
                gds,
            } => {
                if *gds || done {
                    return Err(refuse(at, "geometry GDS or access after completion"));
                }
                let Some(Operand::Vector {
                    reg: address,
                    dwords: 1,
                }) = addr
                else {
                    return Err(refuse(at, "geometry ring address"));
                };
                if name == "ds_read_b32" || name == "ds_read2_b32" {
                    let vertex_base = *proven_inputs
                        .get(&at)
                        .ok_or(refuse(at, "geometry input ring address is not proven"))?;
                    if u32::from(vertex_base) >= input_vertices {
                        return Err(refuse(
                            at,
                            "geometry reads a vertex outside its input primitive",
                        ));
                    }
                    let base = u32::from(vertex_base) * input_stride;
                    let offsets = if name == "ds_read_b32" {
                        vec![u32::from(*offset0) | (u32::from(*offset1) << 8)]
                    } else {
                        vec![4 * u32::from(*offset0), 4 * u32::from(*offset1)]
                    };
                    let Some(Operand::Vector { reg: dst, dwords }) = dst else {
                        return Err(refuse(at, "geometry input destination"));
                    };
                    if usize::from(*dwords) != offsets.len() {
                        return Err(refuse(at, "geometry input width"));
                    }
                    let mut words = Vec::new();
                    for delta in offsets {
                        let a = base
                            .checked_add(delta)
                            .ok_or(refuse(at, "geometry input address overflow"))?;
                        let vertex = a / input_stride;
                        let inside = a % input_stride;
                        if vertex != u32::from(vertex_base) || inside % 4 != 0 {
                            return Err(refuse(at, "geometry input address outside vertex"));
                        }
                        let (element, column) =
                            lookup(&inputs, inside / 16, ((inside % 16) / 4) as u8).ok_or(
                                refuse(at, "geometry input is missing from the signature"),
                            )?;
                        words.push(InputWord {
                            vertex: vertex as u8,
                            element,
                            column,
                        });
                    }
                    ops.insert(at, GeometryOp::Read { dst: *dst, words });
                } else if name == "ds_write2_b32" {
                    let base = inst
                        .read(Reg::V(*address))
                        .ok_or(refuse(at, "geometry output ring address"))?;
                    if ring_base.is_some_and(|old| old != base) {
                        return Err(refuse(at, "geometry output ring has multiple bases"));
                    }
                    ring_base = Some(base);
                    if data.len() != 2 {
                        return Err(refuse(at, "geometry output width"));
                    }
                    let mut words = Vec::new();
                    for (source, offset) in [*offset0, *offset1].into_iter().enumerate() {
                        let index = u32::from(offset);
                        if index / output_stride != u32::from(emitted) {
                            return Err(refuse(
                                at,
                                "geometry write does not belong to the next emitted vertex",
                            ));
                        }
                        let i = index % output_stride;
                        let (element, column) = lookup(&outputs, i / 4, (i % 4) as u8)
                            .ok_or(refuse(at, "geometry output is missing from the signature"))?;
                        if !seen.insert((element, column)) {
                            return Err(refuse(at, "duplicate geometry output write"));
                        }
                        words.push(OutputWord {
                            element,
                            column,
                            source,
                        });
                    }
                    ops.insert(at, GeometryOp::Write(words));
                } else {
                    return Err(refuse(at, "unsupported geometry LDS operation"));
                }
            }
            Fields::Sopp { imm } if name == "s_sendmsg" => {
                let op = match *imm {
                    0x22 | 0x32 if !done => {
                        if seen != expected {
                            return Err(refuse(at, "geometry emitted an incomplete vertex"));
                        }
                        seen.clear();
                        emitted += 1;
                        strip_vertices += 1;
                        if emitted > info.max_vertices {
                            return Err(refuse(at, "geometry emits too many vertices"));
                        }
                        if *imm == 0x32 {
                            strip_vertices = 0;
                            GeometryOp::EmitCut
                        } else {
                            GeometryOp::Emit
                        }
                    }
                    0x12 if !done && strip_vertices > 0 && seen.is_empty() => {
                        strip_vertices = 0;
                        GeometryOp::Cut
                    }
                    0x03 if !done && strip_vertices == 0 && seen.is_empty() => {
                        done = true;
                        GeometryOp::Done
                    }
                    _ => return Err(refuse(at, "unsupported geometry message or ordering")),
                };
                ops.insert(at, op);
            }
            Fields::Sopp { .. }
                if !matches!(name, "s_nop" | "s_waitcnt" | "s_endpgm" | "s_inst_prefetch") =>
            {
                return Err(refuse(at, "unverified geometry control instruction"));
            }
            Fields::Smem { .. }
                if !(name.starts_with("s_load_dword")
                    || name.starts_with("s_buffer_load_dword")) =>
            {
                return Err(refuse(at, "unverified geometry scalar memory instruction"));
            }
            Fields::Image { .. }
            | Fields::Buffer { .. }
            | Fields::Flat { .. }
            | Fields::Exp { .. } => {
                return Err(refuse(
                    at,
                    "unverified geometry memory or export instruction",
                ));
            }
            _ => {}
        }
    }
    if strip_vertices != 0 || !done || !seen.is_empty() {
        return Err(refuse(0, "geometry stream did not complete"));
    }
    let ring_bytes = output_stride * 4 * u32::from(info.max_vertices);
    let (system_load_offset, ring_setup_offsets) = if let Some(base) = ring_base {
        verify_ring_base(program, base, ring_bytes)?
    } else {
        // An invocation may finish without emitting anything. Its output
        // ring setup is still removed only if exactly one candidate has the
        // proved hardware form and none of its values escape on this path.
        let mut matches = program.blocks[0]
            .insts
            .iter()
            .filter(|i| i.name() == "v_mad_u32_u24")
            .flat_map(|i| {
                i.writes
                    .iter()
                    .filter_map(|(r, v)| matches!(r, Reg::V(_)).then_some(*v))
            })
            .filter_map(|base| verify_ring_base(program, base, ring_bytes).ok());
        let only = matches
            .next()
            .ok_or(refuse(0, "geometry output ring is absent or unproven"))?;
        if matches.next().is_some() {
            return Err(refuse(0, "geometry output ring is ambiguous"));
        }
        only
    };
    Ok(GeometryPlan {
        ops,
        input_stride,
        system_load_offset,
        ring_setup_offsets,
    })
}

/// Prove the output LDS base is the merged-stage ring address and that its
/// intermediate values do not feed shader data or unrelated side effects.
fn verify_ring_base(
    p: &crate::ir::Program,
    ring_base: crate::ir::Value,
    bytes: u32,
) -> Result<(usize, Vec<usize>), ShaderError> {
    use crate::gfx10::{Fields, Operand};
    use crate::ir::{Inst, Reg, Value};
    use std::collections::{HashMap, HashSet};
    let fail = || ShaderError::Unsupported {
        offset: 0,
        what: "geometry output ring address is not proven",
    };
    let block = p.blocks.first().ok_or_else(fail)?;
    let defs: HashMap<Value, &Inst> = block
        .insts
        .iter()
        .flat_map(|i| i.writes.iter().map(move |(_, v)| (*v, i)))
        .collect();
    let defined = |v: Value, name: &str| -> Result<&Inst, ShaderError> {
        let i = *defs.get(&v).ok_or_else(fail)?;
        if i.name() != name {
            return Err(fail());
        }
        Ok(i)
    };
    let input = |r: Reg| {
        p.inputs
            .iter()
            .find_map(|&(reg, v)| (reg == r).then_some(v))
    };
    let read = |i: &Inst, op: Operand| -> Result<Value, ShaderError> {
        match op {
            Operand::Scalar { code, dwords: 1 } => i.read(Reg::S(code)).ok_or_else(fail),
            Operand::Vector { reg, dwords: 1 } => i.read(Reg::V(reg)).ok_or_else(fail),
            _ => Err(fail()),
        }
    };
    let mad = defined(ring_base, "v_mad_u32_u24")?;
    let Fields::Valu(v) = &mad.fields else {
        return Err(fail());
    };
    if v.src.len() != 3
        || v.src[0] != Operand::Literal(bytes)
        || !matches!(v.src[1], Operand::Vector { dwords: 1, .. })
        || !matches!(v.src[2], Operand::Scalar { code: 0, dwords: 1 })
        || v.neg != 0
        || v.abs != 0
        || v.dpp.is_some()
        || v.sdwa.is_some()
    {
        return Err(fail());
    }
    let lane_hi = defined(read(mad, v.src[1])?, "v_mbcnt_hi_u32_b32")?;
    let Fields::Valu(hi) = &lane_hi.fields else {
        return Err(fail());
    };
    if hi.src.len() != 2 || hi.src[0] != Operand::Const(193) {
        return Err(fail());
    }
    let lane_lo = defined(read(lane_hi, hi.src[1])?, "v_mbcnt_lo_u32_b32")?;
    let Fields::Valu(lo) = &lane_lo.fields else {
        return Err(fail());
    };
    if lo.src.as_slice() != [Operand::Const(193), Operand::Const(128)] {
        return Err(fail());
    }
    let add = defined(read(mad, v.src[2])?, "s_add_i32")?;
    let Fields::Sop { src, .. } = &add.fields else {
        return Err(fail());
    };
    if src.len() != 2
        || src[1] != (Operand::Scalar { code: 2, dwords: 1 })
        || Some(read(add, src[1])?) != input(Reg::S(2))
    {
        return Err(fail());
    }
    let shift = defined(read(add, src[0])?, "s_lshl_b32")?;
    let Fields::Sop { src, .. } = &shift.fields else {
        return Err(fail());
    };
    if src.len() != 2 || src[1] != Operand::Const(136) {
        return Err(fail());
    }
    let load = defined(read(shift, src[0])?, "s_load_dword")?;
    let Fields::Smem {
        data,
        base,
        offset,
        soffset,
        ..
    } = &load.fields
    else {
        return Err(fail());
    };
    if *data != Some(Operand::Scalar { code: 0, dwords: 1 })
        || *base != (Operand::Scalar { code: 0, dwords: 2 })
        || *offset != 0xb8
        || *soffset
            != (Operand::Scalar {
                code: 125,
                dwords: 1,
            })
    {
        return Err(fail());
    }
    let low = defined(load.read(Reg::S(0)).ok_or_else(fail)?, "s_mov_b32")?;
    let Fields::Sop { src, .. } = &low.fields else {
        return Err(fail());
    };
    if src.as_slice() != [Operand::Scalar { code: 8, dwords: 1 }]
        || low.read(Reg::S(8)) != input(Reg::S(8))
    {
        return Err(fail());
    }
    let high = defined(load.read(Reg::S(1)).ok_or_else(fail)?, "s_and_b32")?;
    let Fields::Sop { src, .. } = &high.fields else {
        return Err(fail());
    };
    if src.as_slice()
        != [
            Operand::Scalar { code: 9, dwords: 1 },
            Operand::Literal(255),
        ]
        || high.read(Reg::S(9)) != input(Reg::S(9))
    {
        return Err(fail());
    }
    let setup = [low, high, lane_lo, load, lane_hi, shift, add, mad];
    let offsets: HashSet<usize> = setup.iter().map(|i| i.machine.offset).collect();
    let values: HashSet<Value> = setup
        .iter()
        .flat_map(|i| i.writes.iter().map(|(_, v)| *v))
        .collect();
    for i in &block.insts {
        if offsets.contains(&i.machine.offset) {
            continue;
        }
        for &(reg, value) in &i.reads {
            if !values.contains(&value) {
                continue;
            }
            let allowed = match &i.fields {
                Fields::Ds {
                    addr:
                        Some(Operand::Vector {
                            reg: address,
                            dwords: 1,
                        }),
                    data,
                    ..
                } if i.name() == "ds_write2_b32"
                    && reg == Reg::V(*address)
                    && value == ring_base =>
                {
                    !data
                        .iter()
                        .any(|op| matches!(op, Operand::Vector { reg, .. } if reg == address))
                }
                // SSA reads an LDS load's old destination solely to preserve
                // inactive lanes. The proved all-active GS invocation replaces it.
                Fields::Ds {
                    dst: Some(Operand::Vector { reg: dst, dwords }),
                    addr,
                    data,
                    ..
                } if i.name().starts_with("ds_read")
                    && data.is_empty()
                    && !matches!(addr, Some(Operand::Vector { reg: a, .. }) if Reg::V(*a) == reg) =>
                {
                    matches!(reg, Reg::V(r) if r >= *dst && u16::from(r) < u16::from(*dst) + u16::from(*dwords))
                }
                _ => false,
            };
            if !allowed {
                return Err(fail());
            }
        }
    }
    let mut offsets: Vec<_> = offsets.into_iter().collect();
    offsets.sort_unstable();
    Ok((load.machine.offset, offsets))
}

/// Remove only the proved merged-wave and internal output-ring setup; the
/// virtual ring operations themselves are left for geometry lowering.
pub(super) fn normalize(
    native: &mut crate::NativeProgram,
    program: &crate::ir::Program,
    plan: &GeometryPlan,
) -> Result<(), ShaderError> {
    use crate::gfx10::{Fields, Operand};
    use crate::ir::Reg;
    use std::collections::HashSet;
    let refuse = |offset, what| ShaderError::Unsupported { offset, what };
    let block = program
        .blocks
        .first()
        .ok_or(refuse(0, "geometry program is empty"))?;
    let input_s3 = program
        .inputs
        .iter()
        .find_map(|&(r, v)| (r == Reg::S(3)).then_some(v))
        .ok_or(refuse(0, "geometry merged-wave input"))?;
    let uses: Vec<_> = block
        .insts
        .iter()
        .filter(|i| i.machine.offset >= 0x30 && i.reads.iter().any(|&(_, v)| v == input_s3))
        .collect();
    let [bfe] = uses.as_slice() else {
        return Err(refuse(0, "geometry merged-wave input has other uses"));
    };
    let Fields::Sop { dst, src, .. } = &bfe.fields else {
        return Err(refuse(bfe.machine.offset, "geometry wave ID extraction"));
    };
    if bfe.name() != "s_bfe_u32"
        || *dst != Some(Operand::Scalar { code: 3, dwords: 1 })
        || src.as_slice()
            != [
                Operand::Scalar { code: 3, dwords: 1 },
                Operand::Literal(0x0008_0010),
            ]
    {
        return Err(refuse(bfe.machine.offset, "geometry wave ID extraction"));
    }
    let wave_id = bfe
        .write(Reg::S(3))
        .ok_or(refuse(bfe.machine.offset, "geometry wave ID result"))?;
    let wave_uses: Vec<_> = block
        .insts
        .iter()
        .filter(|i| i.reads.iter().any(|&(_, v)| v == wave_id))
        .collect();
    let [mov] = wave_uses.as_slice() else {
        return Err(refuse(
            bfe.machine.offset,
            "geometry wave ID has other uses",
        ));
    };
    let Fields::Sop { dst, src, .. } = &mov.fields else {
        return Err(refuse(mov.machine.offset, "geometry wave ID destination"));
    };
    if mov.name() != "s_mov_b32"
        || *dst
            != Some(Operand::Scalar {
                code: 124,
                dwords: 1,
            })
        || src.as_slice() != [Operand::Scalar { code: 3, dwords: 1 }]
    {
        return Err(refuse(mov.machine.offset, "geometry wave ID destination"));
    }
    let m0 = mov
        .write(Reg::S(124))
        .ok_or(refuse(mov.machine.offset, "geometry message wave ID"))?;
    for i in &block.insts {
        for &(reg, value) in &i.reads {
            if value == m0
                && !(reg == Reg::S(124)
                    && i.name() == "s_sendmsg"
                    && plan.ops.contains_key(&i.machine.offset))
            {
                return Err(refuse(
                    i.machine.offset,
                    "geometry message wave ID has another use",
                ));
            }
            if bfe.writes.iter().any(|&(r, v)| r == Reg::Scc && v == value) {
                return Err(refuse(
                    i.machine.offset,
                    "geometry wave ID condition has another use",
                ));
            }
        }
    }
    // The prologue also writes s0 and SCC. Dropping it is safe only when
    // their SSA results do not reach any later instruction. EXEC itself is
    // represented by active host GS invocations, as checked above.
    let prologue = [0x1c, 0x24, 0x28, 0x2c];
    for source in block
        .insts
        .iter()
        .filter(|i| prologue.contains(&i.machine.offset))
    {
        for &(reg, value) in &source.writes {
            if !matches!(reg, Reg::S(0) | Reg::Scc) {
                continue;
            }
            if let Some(use_inst) = block.insts.iter().find(|i| {
                !prologue.contains(&i.machine.offset) && i.reads.iter().any(|&(_, v)| v == value)
            }) {
                return Err(refuse(
                    use_inst.machine.offset,
                    "geometry prologue data escapes",
                ));
            }
        }
    }
    let mut remove: HashSet<usize> = plan.ring_setup_offsets.iter().copied().collect();
    remove.extend([
        0x1c,
        0x24,
        0x28,
        0x2c,
        bfe.machine.offset,
        mov.machine.offset,
    ]);
    // Explicit EXEC operands or additional cross-lane operations could depend
    // on console wave behavior, unlike implicit per-lane execution guards.
    for i in &block.insts {
        if remove.contains(&i.machine.offset) {
            continue;
        }
        let explicit_exec = match &i.fields {
            Fields::Sop { src, .. } => src.iter().any(|o| {
                matches!(
                    o,
                    Operand::Scalar {
                        code: 126 | 127,
                        ..
                    }
                )
            }),
            Fields::Valu(v) => {
                v.src.iter().any(|o| {
                    matches!(
                        o,
                        Operand::Scalar {
                            code: 126 | 127,
                            ..
                        }
                    )
                }) || v.dpp.is_some()
                    || i.name().starts_with("v_readlane")
                    || i.name().starts_with("v_readfirstlane")
                    || i.name().starts_with("v_writelane")
                    || i.name().starts_with("v_permlane")
                    || i.name().starts_with("v_mbcnt")
            }
            _ => false,
        };
        if explicit_exec {
            return Err(refuse(
                i.machine.offset,
                "geometry uses a console wave mask or cross-lane value",
            ));
        }
    }
    // Every removed instruction's complete dword span becomes s_nop 0;
    // offsets of proved ring operations and literal data stay unchanged.
    for i in &block.insts {
        if !remove.remove(&i.machine.offset) {
            continue;
        }
        let begin = i.machine.offset;
        let end = begin
            .checked_add(i.machine.words.len() * 4)
            .ok_or(refuse(begin, "geometry instruction span overflow"))?;
        let bytes = native
            .code
            .get_mut(begin..end)
            .ok_or(refuse(begin, "geometry instruction span outside program"))?;
        for dword in bytes.chunks_exact_mut(4) {
            dword.copy_from_slice(&0xbf80_0000u32.to_le_bytes());
        }
    }
    if !remove.is_empty() {
        return Err(refuse(0, "geometry setup instruction missing"));
    }
    Ok(())
}

/// Derive a test-only four-vertex-limit GS from a local three-vertex fixture.
/// The code still emits three vertices; adjust only the ring allocation stride.
#[cfg(test)]
pub(super) fn fixture_max_four(bytes: &[u8]) -> Result<super::HostShader, ShaderError> {
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let stride_site = original
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .find(|i| {
            i.name() == "v_mad_u32_u24" && plan.ring_setup_offsets.contains(&i.machine.offset)
        })
        .ok_or(ShaderError::Malformed("fixture ring stride missing"))?
        .machine
        .offset
        + 8;
    let old = crate::dxbc::u32_at(&n.code, stride_site)?;
    if old % 3 != 0 {
        return Err(ShaderError::Malformed("fixture ring stride"));
    }
    let next = old / 3 * 4;
    n.code[stride_site..stride_site + 4].copy_from_slice(&next.to_le_bytes());
    let crate::native::StageIo::Gs(ref mut gs) = n.io else {
        return Err(ShaderError::Malformed("fixture stage"));
    };
    gs.max_vertices = 4;
    if let Some(ref mut layout) = gs.native_layout {
        layout.max_vertices = 4;
        layout.primitive_dwords = layout.vertex_dwords * 4;
    }
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &original, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Test the lowering of an intermediate strip cut by inserting it after the
/// first vertex of a local sample; the result has two degenerate strips.
#[cfg(test)]
pub(super) fn fixture_split_strip(bytes: &[u8]) -> Result<super::HostShader, ShaderError> {
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let first = plan
        .ops
        .iter()
        .find_map(|(&at, op)| matches!(op, GeometryOp::Emit).then_some(at))
        .ok_or(ShaderError::Malformed("fixture emit missing"))?;
    n.code
        .splice(first + 4..first + 4, 0xbf90_0012u32.to_le_bytes());
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &original, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Replace a fixture's final separate EMIT and CUT with EMIT_CUT.
#[cfg(test)]
pub(super) fn fixture_emit_cut(bytes: &[u8]) -> Result<super::HostShader, ShaderError> {
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let emit = plan
        .ops
        .iter()
        .rev()
        .find_map(|(&at, op)| matches!(op, GeometryOp::Emit).then_some(at))
        .ok_or(ShaderError::Malformed("fixture emit missing"))?;
    let cut = plan
        .ops
        .iter()
        .find_map(|(&at, op)| matches!(op, GeometryOp::Cut).then_some(at))
        .ok_or(ShaderError::Malformed("fixture cut missing"))?;
    if emit >= cut {
        return Err(ShaderError::Malformed("fixture emit/cut order"));
    }
    n.code[emit..emit + 4].copy_from_slice(&0xbf90_0032u32.to_le_bytes());
    n.code[cut..cut + 4].copy_from_slice(&0xbf80_0000u32.to_le_bytes());
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &original, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Test alternate output topologies with the same verified guest instructions.
#[cfg(test)]
pub(super) fn fixture_output_topology(
    bytes: &[u8],
    topology: u32,
) -> Result<super::HostShader, ShaderError> {
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let crate::native::StageIo::Gs(ref mut gs) = n.io else {
        return Err(ShaderError::Malformed("fixture stage"));
    };
    gs.output_topology = topology;
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &original, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Test point/line GS inputs: clone a fixture's input reads to vertex zero,
/// then form a known triangle by adding one to selected coordinates.
#[cfg(test)]
pub(super) fn fixture_input_primitive(
    bytes: &[u8],
    primitive: u32,
    output_topology: u32,
) -> Result<super::HostShader, ShaderError> {
    use crate::gfx10::{Fields, Operand};
    if !matches!(primitive, 1 | 2) {
        return Err(ShaderError::Malformed("fixture input primitive"));
    }
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut reads = Vec::new();
    let mut base = None;
    for (&at, op) in &plan.ops {
        if let GeometryOp::Read { words, .. } = op {
            let i = original
                .blocks
                .iter()
                .flat_map(|b| &b.insts)
                .find(|i| i.machine.offset == at)
                .ok_or(ShaderError::Malformed("fixture read missing"))?;
            let Fields::Ds {
                addr: Some(Operand::Vector { reg, dwords: 1 }),
                ..
            } = i.fields
            else {
                return Err(ShaderError::Malformed("fixture read address"));
            };
            let vertex = words
                .first()
                .ok_or(ShaderError::Malformed("fixture read words"))?
                .vertex;
            if vertex == 0 {
                base = Some(reg);
            }
            reads.push((at, vertex));
        }
    }
    let base = base.ok_or(ShaderError::Malformed("fixture vertex zero"))?;
    let first = reads
        .first()
        .ok_or(ShaderError::Malformed("fixture no input reads"))?
        .0;
    let last = reads
        .last()
        .ok_or(ShaderError::Malformed("fixture no input reads"))?
        .0;
    for &(at, vertex) in &reads {
        if primitive == 1 || vertex != 1 {
            n.code[at + 4] = 31;
        }
    }
    // Keep vertex zero's LDS offset before the guest overwrites its VGPR.
    let save = 0x7e00_0200u32 | (31u32 << 17) | (0x100 + u32::from(base));
    let uv = super::signature(
        c.part(crate::FourCC::ISG1)
            .ok_or(ShaderError::Malformed("fixture input signature"))?
            .data,
    )?
    .iter()
    .any(|e| e.name == "TEXCOORD");
    let add_one = |reg: u32| 0x0600_00f2u32 | (reg << 17) | (reg << 9);
    // The inserted arithmetic consumes LDS reads: wait for them on the
    // guest as well as preserving their data dependencies in host DXIL.
    let mut edits = 0xbf8c_c07fu32.to_le_bytes().to_vec();
    if primitive == 1 {
        edits.extend(add_one(2).to_le_bytes());
    }
    edits.extend(add_one(if uv { 1 } else { 23 }).to_le_bytes());
    n.code.splice(last + 8..last + 8, edits);
    n.code.splice(first..first, save.to_le_bytes());
    n.vgprs = n.vgprs.max(32);
    let crate::native::StageIo::Gs(ref mut gs) = n.io else {
        return Err(ShaderError::Malformed("fixture stage"));
    };
    gs.input_primitive = primitive;
    gs.output_topology = output_topology;
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &original, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Redirect a fixture's three guest input vertices to adjacency vertices
/// 1/2/3 (line adjacency) or 3/4/5 (triangle adjacency).
#[cfg(test)]
pub(super) fn fixture_adjacency(
    bytes: &[u8],
    primitive: u32,
    output_topology: u32,
) -> Result<super::HostShader, ShaderError> {
    let mapped = match primitive {
        6 => [1u8, 2, 3],
        7 => [3u8, 4, 5],
        _ => return Err(ShaderError::Malformed("fixture adjacency primitive")),
    };
    fixture_adjacency_mapped(bytes, primitive, output_topology, mapped)
}

#[cfg(test)]
fn fixture_adjacency_mapped(
    bytes: &[u8],
    primitive: u32,
    output_topology: u32,
    mapped: [u8; 3],
) -> Result<super::HostShader, ShaderError> {
    use crate::ir::Reg;
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let p = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &p)?;
    if p.blocks.iter().flat_map(|b| &b.insts).any(|i| {
        i.reads
            .iter()
            .chain(&i.writes)
            .any(|(r, _)| matches!(r, Reg::V(27..=29)))
    }) {
        return Err(ShaderError::Malformed("fixture temporary VGPRs are in use"));
    }
    for (&at, op) in &plan.ops {
        if let GeometryOp::Read { words, .. } = op {
            let vertex = words
                .first()
                .ok_or(ShaderError::Malformed("fixture input word"))?
                .vertex;
            if vertex > 2 {
                return Err(ShaderError::Malformed("fixture vertex"));
            }
            n.code[at + 4] = 27 + vertex;
        }
    }
    // GFX10 merged-GS offsets: v0 contains vertices 0/1, v1 2/3,
    // v4 4/5. Materialize three byte offsets in otherwise unused VGPRs.
    let shl = |dst: u32, src: u32| 0x3400_0000u32 | (dst << 17) | (src << 9) | 0x82;
    let shr16 = |dst: u32, src: u32| 0x2c00_0000u32 | (dst << 17) | (src << 9) | 0x90;
    let and_mask = |dst: u32| 0x3600_0000u32 | (dst << 17) | (dst << 9) | 0xff;
    let mut prelude = Vec::new();
    for (k, vertex) in mapped.into_iter().enumerate() {
        let dst = 27 + k as u32;
        let src = match vertex / 2 {
            0 => 0,
            1 => 1,
            _ => 4,
        };
        if vertex % 2 == 0 {
            prelude.extend(shl(dst, src).to_le_bytes());
            prelude.extend(and_mask(dst).to_le_bytes());
            prelude.extend(0x0003_fffcu32.to_le_bytes());
        } else {
            prelude.extend(shr16(dst, src).to_le_bytes());
            prelude.extend(shl(dst, dst).to_le_bytes());
        }
    }
    n.code.splice(0x30..0x30, prelude);
    n.vgprs = n.vgprs.max(32);
    let crate::native::StageIo::Gs(ref mut gs) = n.io else {
        return Err(ShaderError::Malformed("fixture stage"));
    };
    gs.input_primitive = primitive;
    gs.output_topology = output_topology;
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &original, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Preserve the guest primitive ID in v30 and export it in TEXCOORD0.
#[cfg(test)]
pub(super) fn fixture_primitive_id(bytes: &[u8]) -> Result<super::HostShader, ShaderError> {
    fixture_system_input(bytes, 2)
}

#[cfg(test)]
fn fixture_system_input(bytes: &[u8], input_reg: u32) -> Result<super::HostShader, ShaderError> {
    use crate::ir::Reg;
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let p = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &p)?;
    if p.blocks.iter().flat_map(|b| &b.insts).any(|i| {
        i.reads
            .iter()
            .chain(&i.writes)
            .any(|(r, _)| *r == Reg::V(30))
    }) {
        return Err(ShaderError::Malformed(
            "fixture primitive-ID temporary is in use",
        ));
    }
    let outputs = super::signature(
        c.part(crate::FourCC::OSG1)
            .ok_or(ShaderError::Malformed("fixture output signature"))?
            .data,
    )?;
    let id = outputs
        .iter()
        .position(|e| e.name == "TEXCOORD" && e.index == 0 && e.comp == 5)
        .ok_or(ShaderError::Malformed("fixture integer output"))?;
    let mut writes = 0;
    for (&at, op) in &plan.ops {
        if let GeometryOp::Write(words) = op {
            for w in words.iter().filter(|w| w.element == id && w.column == 0) {
                n.code[at + 5 + w.source] = 30;
                writes += 1;
            }
        }
    }
    if writes != 3 {
        return Err(ShaderError::Malformed("fixture primitive-ID writes"));
    }
    // v2 is GS primitive ID on the merged GFX10 ABI. Preserve it before
    // the guest uses v2 to calculate its output-ring address.
    let mov = 0x7e00_0200u32 | (30 << 17) | (0x100 + input_reg);
    n.code.splice(0x30..0x30, mov.to_le_bytes());
    n.vgprs = n.vgprs.max(31);
    let original = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &original)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &original, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    if input_reg == 2
        && !io
            .inputs
            .iter()
            .any(|(_, input)| *input == crate::io::Input::PrimitiveId)
    {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "geometry primitive ID was not raised",
        });
    }
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Add a branch to the next instruction to exercise the linear CFG proof.
#[cfg(test)]
pub(super) fn fixture_linear_jump(bytes: &[u8]) -> Result<super::HostShader, ShaderError> {
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    n.code.splice(0x30..0x30, 0xbf82_0000u32.to_le_bytes());
    let original = crate::spill::build(&n)?;
    let proof = linearize(&original)?;
    let plan = analyze(&c, &n, &proof)?;
    let mut normalized = n.clone();
    normalize(&mut normalized, &proof, &plan)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

/// Mark the UV output flat in a copied fixture's PSV signature.
#[cfg(test)]
pub(super) fn fixture_flat_output(bytes: &[u8]) -> Result<super::HostShader, ShaderError> {
    let c = crate::Container::parse(bytes)?;
    let mut psv = c
        .part(crate::FourCC::PSV0)
        .ok_or(ShaderError::Malformed("fixture PSV missing"))?
        .data
        .to_vec();
    let info_size = crate::dxbc::u32_at(&psv, 0)? as usize;
    let info = psv
        .get(4..4 + info_size)
        .ok_or(ShaderError::Malformed("fixture PSV info"))?;
    if info.len() < 36 {
        return Err(ShaderError::Malformed("fixture PSV info too old"));
    }
    let inputs = usize::from(info[28]);
    let outputs = usize::from(info[29]);
    let mut at = 4 + info_size;
    let resources = crate::dxbc::u32_at(&psv, at)? as usize;
    at += 4;
    if resources != 0 {
        let size = crate::dxbc::u32_at(&psv, at)? as usize;
        at += 4 + size * resources;
    }
    let strings = crate::dxbc::u32_at(&psv, at)? as usize;
    at += 4 + strings;
    let indices = crate::dxbc::u32_at(&psv, at)? as usize;
    at += 4 + indices * 4;
    let stride = crate::dxbc::u32_at(&psv, at)? as usize;
    at += 4;
    if stride < 16 {
        return Err(ShaderError::Malformed("fixture PSV signature stride"));
    }
    let mut found = 0;
    for index in inputs..inputs + outputs {
        let row = psv
            .get_mut(at + index * stride..at + (index + 1) * stride)
            .ok_or(ShaderError::Malformed("fixture PSV signature"))?;
        if row[9] == 3 && row[10] == 0x42 && row[11] == 0 {
            row[13] = 1;
            found += 1;
        }
    }
    if found != 1 {
        return Err(ShaderError::Malformed("fixture UV output record"));
    }
    let parts: Vec<_> = c
        .parts
        .iter()
        .map(|p| {
            (
                p.fourcc,
                if p.fourcc == crate::FourCC::PSV0 {
                    psv.as_slice()
                } else {
                    p.data
                },
            )
        })
        .collect();
    super::translate(&crate::dxbc::build(&parts))
}

/// Derive a test GS with either a root-uniform phi diamond or two
/// branch-local writes to the first vertex's integer output.
#[cfg(test)]
pub(super) fn fixture_uniform_branch(
    bytes: &[u8],
    mode: &str,
) -> Result<super::HostShader, ShaderError> {
    use crate::ir::Reg;
    let c = crate::Container::parse(bytes)?;
    let mut n = crate::native_programs(
        c.part(crate::FourCC::DXIL)
            .ok_or(ShaderError::Malformed("fixture DXIL missing"))?
            .data,
    )?
    .into_iter()
    .find(|p| p.stage == crate::HwStage::Gs)
    .ok_or(ShaderError::Malformed("fixture GS missing"))?;
    attach(&mut n, &c)?;
    let p = crate::spill::build(&n)?;
    let plan = analyze(&c, &n, &p)?;
    let shift_reg = n
        .layout
        .iter()
        .find(|r| r.root == crate::RootType::Constants && r.sgprs > 0)
        .and_then(|r| r.user_data.checked_add(8))
        .filter(|&r| r < 106)
        .ok_or(ShaderError::Malformed("fixture branch root constant"))?;
    let compare = 0xbf06_8000u32 | u32::from(shift_reg);
    let set_one = 0xbe80_0381u32 | (u32::from(shift_reg) << 16);
    if mode == "write" {
        if p.blocks.iter().flat_map(|b| &b.insts).any(|i| {
            i.reads
                .iter()
                .chain(&i.writes)
                .any(|(r, _)| *r == Reg::V(30))
        }) {
            return Err(ShaderError::Malformed("fixture branch temporary is in use"));
        }
        let outputs = super::signature(
            c.part(crate::FourCC::OSG1)
                .ok_or(ShaderError::Malformed("fixture output signature"))?
                .data,
        )?;
        let id = outputs
            .iter()
            .position(|e| e.name == "TEXCOORD" && e.index == 0 && e.comp == 5)
            .ok_or(ShaderError::Malformed("fixture integer output"))?;
        let (at, source) = plan
            .ops
            .iter()
            .find_map(|(&at, op)| match op {
                GeometryOp::Write(words) => words
                    .iter()
                    .find(|w| w.element == id && w.column == 0)
                    .map(|w| (at, w.source)),
                _ => None,
            })
            .ok_or(ShaderError::Malformed("fixture output write"))?;
        let original = n
            .code
            .get(at..at + 8)
            .ok_or(ShaderError::Malformed("fixture output instruction"))?
            .to_vec();
        let mut alternate = original.clone();
        alternate[5 + source] = 30;
        let mut diamond = Vec::new();
        for word in [0x7e3c_02f2u32, compare, 0xbf85_0003] {
            diamond.extend(word.to_le_bytes());
        }
        diamond.extend(&original);
        diamond.extend(0xbf82_0002u32.to_le_bytes());
        diamond.extend(alternate);
        n.code.splice(at..at + 8, diamond);
        n.vgprs = n.vgprs.max(31);
    } else if mode == "cull" {
        let first = plan
            .ops
            .iter()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Write(_)).then_some(at))
            .ok_or(ShaderError::Malformed("fixture output write"))?;
        let done = plan
            .ops
            .iter()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Done).then_some(at))
            .ok_or(ShaderError::Malformed("fixture GS done"))?;
        let distance = done
            .checked_sub(first)
            .filter(|d| d % 4 == 0)
            .map(|d| d / 4)
            .filter(|&d| d <= i16::MAX as usize)
            .ok_or(ShaderError::Malformed("fixture cull branch distance"))?;
        let diamond = [compare, 0xbf85_0000 | distance as u32];
        n.code
            .splice(first..first, diamond.into_iter().flat_map(u32::to_le_bytes));
    } else if mode == "phi" {
        let diamond = [compare, 0xbf85_0001, set_one];
        n.code
            .splice(0x30..0x30, diamond.into_iter().flat_map(u32::to_le_bytes));
    } else {
        return Err(ShaderError::Malformed("fixture branch mode"));
    }
    let original = crate::spill::build(&n)?;
    let (normalized, _) = prepare(&c, &n, &original)?;
    let p = crate::spill::build(&normalized)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
    let io = crate::io::raise(&p, &n)?;
    super::emit_with_retries(&c, &n, &p, &st, &io, &res)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle_gs_psv() -> Vec<u8> {
        let mut data = vec![0u8; 4 + 52];
        data[..4].copy_from_slice(&52u32.to_le_bytes());
        data[4..8].copy_from_slice(&3u32.to_le_bytes());
        data[8..12].copy_from_slice(&5u32.to_le_bytes());
        data[12..16].copy_from_slice(&1u32.to_le_bytes());
        data[16] = 1;
        data[28] = 2;
        data[30..32].copy_from_slice(&3u16.to_le_bytes());
        data
    }

    #[test]
    fn input_address_proof_requires_packed_vertex_bits() {
        let words = [
            0x3406_0082u32,
            0x3614_06ff,
            0x0003_fffc,
            0xd8dc_0100,
            0x0400_000a,
            0xbf81_0000,
        ];
        let native = crate::NativeProgram {
            stage: crate::HwStage::Gs,
            wave64: true,
            vgprs: 16,
            layout: vec![],
            used: vec![],
            io: crate::native::StageIo::Gs(parse_psv(&triangle_gs_psv()).unwrap()),
            code: words.into_iter().flat_map(u32::to_le_bytes).collect(),
        };
        let p = crate::spill::build(&native).unwrap();
        let addresses = prove_input_addresses(&p).unwrap();
        assert_eq!(addresses.get(&12), Some(&0));
        let mut forged = p.clone();
        let i = &mut forged.blocks[0].insts[0];
        if let crate::gfx10::Fields::Valu(v) = &mut i.fields {
            v.src[1] = crate::gfx10::Operand::Literal(0);
        } else {
            panic!("expected vector shift");
        }
        assert!(
            prove_input_addresses(&forged).is_err(),
            "constant zero is not vertex zero's LDS base"
        );
    }

    #[test]
    fn input_address_proof_tracks_both_halves_of_the_third_offset_register() {
        let shl = |dst: u32, src: u32| 0x3400_0000 | (dst << 17) | (src << 9) | 0x82;
        let shr16 = |dst: u32, src: u32| 0x2c00_0000 | (dst << 17) | (src << 9) | 0x90;
        let and_mask = |dst: u32| 0x3600_0000 | (dst << 17) | (dst << 9) | 0xff;
        let words = [
            shl(27, 4),
            and_mask(27),
            0x0003_fffc,
            0xd8d8_0000,
            0x0700_001b,
            shr16(28, 4),
            shl(28, 28),
            0xd8d8_0000,
            0x0800_001c,
            0xbf81_0000,
        ];
        let native = crate::NativeProgram {
            stage: crate::HwStage::Gs,
            wave64: true,
            vgprs: 32,
            layout: vec![],
            used: vec![],
            io: crate::native::StageIo::Gs(parse_psv(&triangle_gs_psv()).unwrap()),
            code: words.into_iter().flat_map(u32::to_le_bytes).collect(),
        };
        let p = crate::spill::build(&native).unwrap();
        let addresses = prove_input_addresses(&p).unwrap();
        assert_eq!(addresses.get(&12), Some(&4));
        assert_eq!(addresses.get(&28), Some(&5));
    }

    #[test]
    fn linear_proof_rejects_branches_cycles_joins_and_unreachable_blocks() {
        use crate::ir::{Block, Exit, Program};
        let block = |offset, preds, exit| Block {
            offset,
            preds,
            phis: Vec::new(),
            insts: Vec::new(),
            exit,
        };
        let p = Program {
            wave64: true,
            vgprs: 0,
            inputs: Vec::new(),
            blocks: vec![
                block(0, vec![], Exit::Jump(1)),
                block(4, vec![0], Exit::End),
            ],
        };
        assert_eq!(linearize(&p).unwrap().blocks.len(), 1);
        let mut bad = p.clone();
        bad.blocks[0].exit = Exit::Branch {
            taken: 1,
            not_taken: 1,
        };
        assert!(linearize(&bad).is_err());
        let mut bad = p.clone();
        bad.blocks[1].exit = Exit::Jump(0);
        assert!(linearize(&bad).is_err());
        let mut bad = p.clone();
        bad.blocks[1].preds.push(0);
        assert!(linearize(&bad).is_err());
        let mut bad = p.clone();
        bad.blocks.push(block(8, vec![], Exit::End));
        assert!(linearize(&bad).is_err());
    }

    #[test]
    fn conditional_path_proof_accepts_root_scc_and_refuses_lane_masks() {
        let native = |words: &[u32]| crate::NativeProgram {
            stage: crate::HwStage::Gs,
            wave64: true,
            vgprs: 4,
            layout: vec![crate::RootParam {
                root: crate::RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 11,
                slot: 0,
            }],
            used: Vec::new(),
            io: crate::native::StageIo::None,
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let n = native(&[
            0xbf06_8013,
            0xbf85_0001,
            0xbe93_0381,
            0xbf06_8013,
            0xbf81_0000,
        ]);
        let p = crate::spill::build(&n).unwrap();
        let paths = control_paths(&p).unwrap();
        assert_eq!(paths.len(), 2);
        assert!(p.blocks.iter().any(|b| !b.phis.is_empty()));
        for path in &paths {
            assert!(path_view(&p, path).unwrap().blocks[0].phis.is_empty());
        }
        assert!(prove_uniform_branches(&p, &n, &std::collections::HashSet::new()).is_ok());
        let n = native(&[
            0x7d84_0080,
            0xbf06_806a,
            0xbf85_0001,
            0xbf80_0000,
            0xbf81_0000,
        ]);
        let p = crate::spill::build(&n).unwrap();
        assert!(control_paths(&p).is_ok());
        assert!(prove_uniform_branches(&p, &n, &std::collections::HashSet::new()).is_err());
        // Even if a malformed/ambiguous root table claims s8, the merged-GS
        // ABI uses it as the console driver's internal ring-table pointer.
        let mut n = native(&[0xbf06_8008, 0xbf85_0001, 0xbf80_0000, 0xbf81_0000]);
        n.layout[0].user_data = 0;
        let p = crate::spill::build(&n).unwrap();
        assert!(
            prove_uniform_branches(&p, &n, &std::collections::HashSet::new()).is_err(),
            "hardware ring pointer must not be treated as an application root"
        );
    }

    #[test]
    fn bounded_conditional_paths_reject_cycles_unreachable_blocks_and_bad_phis() {
        use crate::ir::{Block, Exit, Phi, Program, Reg, Value};
        let code = [0xbf06_8013u32, 0xbf85_0001, 0xbe93_0381, 0xbf81_0000];
        let native = crate::NativeProgram {
            stage: crate::HwStage::Gs,
            wave64: true,
            vgprs: 4,
            layout: Vec::new(),
            used: Vec::new(),
            io: crate::native::StageIo::None,
            code: code.into_iter().flat_map(u32::to_le_bytes).collect(),
        };
        let p = crate::spill::build(&native).unwrap();
        let branch = p
            .blocks
            .iter()
            .find(|b| matches!(b.exit, Exit::Branch { .. }))
            .unwrap()
            .insts
            .last()
            .unwrap()
            .clone();
        fn tree(
            blocks: &mut Vec<Block>,
            branch: &crate::ir::Inst,
            pred: Option<usize>,
            depth: usize,
        ) -> usize {
            let at = blocks.len();
            blocks.push(Block {
                offset: at * 4,
                preds: pred.into_iter().collect(),
                phis: Vec::new(),
                insts: Vec::new(),
                exit: Exit::End,
            });
            if depth != 0 {
                let taken = tree(blocks, branch, Some(at), depth - 1);
                let not_taken = tree(blocks, branch, Some(at), depth - 1);
                blocks[at].insts.push(branch.clone());
                blocks[at].exit = Exit::Branch { taken, not_taken };
            }
            at
        }
        let program = |depth| {
            let mut blocks = Vec::new();
            tree(&mut blocks, &branch, None, depth);
            Program {
                wave64: true,
                vgprs: 4,
                blocks,
                inputs: Vec::new(),
            }
        };
        let p = program(5);
        assert_eq!(control_paths(&p).unwrap().len(), 32);
        assert!(
            control_paths(&program(6)).is_err(),
            "64 paths must exceed the bound"
        );
        let mut bad = program(1);
        bad.blocks.push(Block {
            offset: 999,
            preds: Vec::new(),
            phis: Vec::new(),
            insts: Vec::new(),
            exit: Exit::End,
        });
        assert!(
            control_paths(&bad).is_err(),
            "unreachable block must be refused"
        );
        let mut bad = program(1);
        bad.blocks[1].exit = Exit::Jump(0);
        assert!(control_paths(&bad).is_err(), "cycle must be refused");
        let mut bad = program(1);
        bad.blocks[1].phis.push(Phi {
            reg: Reg::S(19),
            value: Value(999),
            args: Vec::new(),
        });
        let paths = control_paths(&bad).unwrap();
        assert!(
            path_view(&bad, &paths[0]).is_err(),
            "malformed phi must be refused"
        );
    }

    #[test]
    fn unconfirmed_e280_only_accepts_observed_single_value() {
        assert!(check_candidate_e280(1).is_ok());
        for candidate in [0, 2, u32::MAX] {
            assert!(
                check_candidate_e280(candidate).is_err(),
                "candidate {candidate}"
            );
        }
    }

    #[test]
    fn parses_geometry_psv_without_fabricating_stage_properties() {
        let p = parse_psv(&triangle_gs_psv()).unwrap();
        assert_eq!(
            p,
            GeometryPsv {
                input_primitive: 3,
                output_topology: 5,
                stream_mask: 1,
                writes_position: true,
                max_vertices: 3,
                native_layout: None,
            }
        );
    }

    #[test]
    fn refuses_truncated_or_wrong_stage_psv() {
        let data = triangle_gs_psv();
        for n in 0..32 {
            assert!(parse_psv(&data[..n]).is_err(), "accepted {n} bytes");
        }
        let mut wrong = data.clone();
        wrong[28] = 0;
        assert!(
            parse_psv(&wrong).is_err(),
            "pixel PSV must not be a geometry PSV"
        );
        let mut wrong = data.clone();
        wrong[..4].copy_from_slice(&400u32.to_le_bytes());
        assert!(
            parse_psv(&wrong).is_err(),
            "truncated runtime info must be refused"
        );
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn reads_geometry_psv_from_real_game_sample() {
        let path = std::env::var_os("VICTORY_GS_FIXTURE").expect("set VICTORY_GS_FIXTURE");
        let data = std::fs::read(path).expect("read GS fixture");
        let c = crate::Container::parse(&data).unwrap();
        let p = parse_psv(c.part(crate::FourCC::PSV0).unwrap().data).unwrap();
        assert_eq!(
            p,
            GeometryPsv {
                input_primitive: 3,
                output_topology: 5,
                stream_mask: 1,
                writes_position: true,
                max_vertices: 3,
                native_layout: None,
            }
        );
        let mut native = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut native, &c).unwrap();
        let crate::native::StageIo::Gs(attached) = native.io else {
            panic!("GS not attached");
        };
        let mut expected = p;
        expected.native_layout = attached.native_layout;
        assert_eq!(attached, expected);
        assert_eq!(attached.native_layout.unwrap().max_vertices, 3);
    }
    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE"]
    fn inspect_real_gs_inputs() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let programs = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data).unwrap();
        for n in programs {
            let p = crate::spill::build(&n).unwrap();
            eprintln!(
                "stage={:?} wave64={} vgprs={} inputs={:?} resources={:?}",
                n.stage, n.wave64, n.vgprs, p.inputs, n.used
            );
            for block in &p.blocks {
                for inst in &block.insts {
                    if inst.machine.offset < 0xf8 {
                        eprintln!(
                            "IR {:x} {} {:?} reads={:?} writes={:?}",
                            inst.machine.offset,
                            inst.name(),
                            inst.fields,
                            inst.reads,
                            inst.writes
                        );
                    }
                }
            }
            for block in &p.blocks {
                for inst in &block.insts {
                    if inst.name().contains("sendmsg") {
                        eprintln!(
                            "MSG {:x} {:?} reads={:?} writes={:?}",
                            inst.machine.offset, inst.fields, inst.reads, inst.writes
                        );
                    }
                }
            }
            let mut tainted = std::collections::HashSet::new();
            for block in &p.blocks {
                for inst in &block.insts {
                    if inst.machine.offset == 0x44
                        || inst.reads.iter().any(|(_, v)| tainted.contains(v))
                    {
                        eprintln!(
                            "TAINT {:x} {} reads={:?} writes={:?}",
                            inst.machine.offset,
                            inst.name(),
                            inst.reads,
                            inst.writes
                        );
                        tainted.extend(inst.writes.iter().map(|(_, v)| *v));
                    }
                }
            }
        }
    }
    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn plans_real_triangle_geometry_rings_and_refuses_invalid_reads() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let p = crate::spill::build(&n).unwrap();
        let plan = analyze(&c, &n, &p).unwrap();
        assert_eq!(plan.system_load_offset, 0x44);
        assert!(matches!(plan.input_stride, 16 | 32));
        if plan.input_stride == 32 {
            assert_eq!(
                plan.ops
                    .values()
                    .filter(|v| matches!(v, GeometryOp::Read { .. }))
                    .count(),
                9
            );
            assert_eq!(
                plan.ops
                    .values()
                    .filter(|v| matches!(v, GeometryOp::Write(_)))
                    .count(),
                21
            );
        }
        assert_eq!(
            plan.ops
                .values()
                .filter(|v| matches!(v, GeometryOp::Emit))
                .count(),
            3
        );
        assert_eq!(
            plan.ops
                .values()
                .filter(|v| matches!(v, GeometryOp::Cut))
                .count(),
            1
        );
        let mut bad = p.clone();
        let i = bad
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.insts)
            .find(|i| i.name() == "ds_read2_b32")
            .unwrap();
        if let crate::gfx10::Fields::Ds { offset0, .. } = &mut i.fields {
            *offset0 = 255;
        }
        assert!(
            analyze(&c, &n, &bad).is_err(),
            "out-of-range input read must be refused"
        );
        let mut bad = p.clone();
        let i = bad
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.insts)
            .find(|i| i.machine.offset == 0x4c)
            .unwrap();
        if let crate::gfx10::Fields::Valu(v) = &mut i.fields {
            v.src[1] = crate::gfx10::Operand::Literal(0);
        }
        assert!(
            analyze(&c, &n, &bad).is_err(),
            "a coincidentally matching constant is not a vertex address"
        );
        let mut bad = p.clone();
        let i = bad
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.insts)
            .find(|i| i.name() == "ds_write2_b32")
            .unwrap();
        if let crate::gfx10::Fields::Ds { offset0, .. } = &mut i.fields {
            *offset0 = 255;
        }
        assert!(
            analyze(&c, &n, &bad).is_err(),
            "out-of-range output write must be refused"
        );
        let mut bad = p.clone();
        let i = bad
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.insts)
            .find(|i| {
                i.name() == "s_sendmsg"
                    && matches!(i.fields, crate::gfx10::Fields::Sopp { imm: 0x22 })
            })
            .unwrap();
        if let crate::gfx10::Fields::Sopp { imm } = &mut i.fields {
            *imm = 0x12;
        }
        assert!(
            analyze(&c, &n, &bad).is_err(),
            "premature cut must be refused"
        );
        let mut bad = n.clone();
        if let crate::native::StageIo::Gs(ref mut info) = bad.io {
            info.max_vertices = 4;
        }
        assert!(
            analyze(&c, &bad, &p).is_err(),
            "inconsistent declared maximum and ring stride must be refused"
        );
        let mut bad = n.clone();
        let crate::native::StageIo::Gs(ref mut gs) = bad.io else {
            unreachable!()
        };
        gs.native_layout.as_mut().unwrap().candidate_e280 = 2;
        assert!(matches!(
            analyze(&c, &bad, &p),
            Err(ShaderError::Unsupported {
                what: "unrecognized geometry FSSM E+0x280 value",
                ..
            })
        ));
        for field in 0..3 {
            let mut bad = n.clone();
            let crate::native::StageIo::Gs(ref mut gs) = bad.io else {
                unreachable!()
            };
            let layout = gs.native_layout.as_mut().unwrap();
            match field {
                0 => layout.primitive_dwords += 1,
                1 => layout.max_vertices += 1,
                _ => layout.vertex_dwords += 1,
            }
            assert!(
                matches!(
                    analyze(&c, &bad, &p),
                    Err(ShaderError::Unsupported {
                        what: "geometry native output layout disagrees with PSV or signature",
                        ..
                    })
                ),
                "corrupt native field {field}"
            );
        }
        let mut bad = n.clone();
        if let crate::native::StageIo::Gs(ref mut gs) = bad.io {
            gs.writes_position = !gs.writes_position;
        }
        assert!(matches!(
            analyze(&c, &bad, &p),
            Err(ShaderError::Unsupported {
                what: "geometry position flag disagrees with the output signature",
                ..
            })
        ));
    }
    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn permits_fewer_vertices_than_the_declared_maximum() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let crate::native::StageIo::Gs(ref mut info) = n.io else {
            panic!("not GS");
        };
        info.max_vertices = 4;
        if let Some(ref mut layout) = info.native_layout {
            layout.max_vertices = 4;
            layout.primitive_dwords = layout.vertex_dwords * 4;
        }
        // This sample has five output rows: 5 * 16 bytes * 4 vertices.
        assert_eq!(&n.code[0xac..0xb0], &240u32.to_le_bytes());
        n.code[0xac..0xb0].copy_from_slice(&320u32.to_le_bytes());
        let p = crate::spill::build(&n).unwrap();
        let plan =
            analyze(&c, &n, &p).expect("three emitted vertices fit the declared maximum of four");
        assert_eq!(
            plan.ops
                .values()
                .filter(|op| matches!(op, GeometryOp::Emit))
                .count(),
            3
        );
        let mut normalized = n.clone();
        normalize(&mut normalized, &p, &plan).unwrap();
        let p = crate::spill::build(&normalized).unwrap();
        let st = crate::structure::structure(&p).unwrap();
        let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st)).unwrap();
        let io = crate::io::raise(&p, &n).unwrap();
        let shader = super::super::emit(&c, &n, &p, &st, &io, &res).unwrap();
        assert_eq!(shader.stage, crate::HwStage::Gs);
        #[cfg(windows)]
        {
            let mut validator = super::super::validator::Validator::load(
                super::super::validator::Validator::default_path().as_deref(),
            )
            .unwrap();
            validator.validate(&mut shader.dxil.clone()).unwrap();
            let host = super::super::host::Host::new(false).unwrap();
            host.geometry_pipeline(&shader)
                .expect("create pipeline with four-vertex maximum");
        }
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn permits_multiple_completed_strips() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let p = crate::spill::build(&n).unwrap();
        let first_emit = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find(|i| {
                i.name() == "s_sendmsg"
                    && matches!(i.fields, crate::gfx10::Fields::Sopp { imm: 0x22 })
            })
            .unwrap()
            .machine
            .offset;
        n.code
            .splice(first_emit + 4..first_emit + 4, 0xbf90_0012u32.to_le_bytes());
        let p = crate::spill::build(&n).unwrap();
        let plan =
            analyze(&c, &n, &p).expect("cut after the first vertex and continue a second strip");
        assert_eq!(
            plan.ops
                .values()
                .filter(|op| matches!(op, GeometryOp::Emit))
                .count(),
            3
        );
        assert_eq!(
            plan.ops
                .values()
                .filter(|op| matches!(op, GeometryOp::Cut))
                .count(),
            2
        );
        let mut normalized = n.clone();
        normalize(&mut normalized, &p, &plan).unwrap();
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn permits_combined_emit_and_cut() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let p = crate::spill::build(&n).unwrap();
        let plan = analyze(&c, &n, &p).unwrap();
        let emit = plan
            .ops
            .iter()
            .rev()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Emit).then_some(at))
            .unwrap();
        let cut = plan
            .ops
            .iter()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Cut).then_some(at))
            .unwrap();
        n.code[emit..emit + 4].copy_from_slice(&0xbf90_0032u32.to_le_bytes());
        n.code[cut..cut + 4].copy_from_slice(&0xbf80_0000u32.to_le_bytes());
        let p = crate::spill::build(&n).unwrap();
        let plan = analyze(&c, &n, &p).expect("combined final emit and cut");
        assert_eq!(
            plan.ops
                .values()
                .filter(|op| matches!(op, GeometryOp::Emit))
                .count(),
            2
        );
        assert_eq!(
            plan.ops
                .values()
                .filter(|op| matches!(op, GeometryOp::EmitCut))
                .count(),
            1
        );
        let mut normalized = n.clone();
        normalize(&mut normalized, &p, &plan).unwrap();
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn accepts_point_and_line_output_topologies() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        for topology in [1u32, 3] {
            let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
                .unwrap()
                .remove(0);
            attach(&mut n, &c).unwrap();
            let crate::native::StageIo::Gs(ref mut info) = n.io else {
                panic!("not GS");
            };
            info.output_topology = topology;
            let p = crate::spill::build(&n).unwrap();
            let plan = analyze(&c, &n, &p).expect("single-stream point or line output");
            let mut normalized = n.clone();
            normalize(&mut normalized, &p, &plan).unwrap();
            let p = crate::spill::build(&normalized).unwrap();
            let st = crate::structure::structure(&p).unwrap();
            let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st)).unwrap();
            let io = crate::io::raise(&p, &n).unwrap();
            let shader = super::super::emit(&c, &n, &p, &st, &io, &res).unwrap();
            let host = crate::Container::parse(&shader.dxil).unwrap();
            let host_info = parse_psv(host.part(crate::FourCC::PSV0).unwrap().data).unwrap();
            assert_eq!(host_info.output_topology, topology);
            #[cfg(windows)]
            {
                let mut validator = super::super::validator::Validator::load(
                    super::super::validator::Validator::default_path().as_deref(),
                )
                .unwrap();
                validator.validate(&mut shader.dxil.clone()).unwrap();
                let host = super::super::host::Host::new(false).unwrap();
                host.geometry_pipeline(&shader)
                    .expect("create point or line output pipeline");
            }
        }
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn accepts_point_and_line_input_primitives() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let original_container = crate::Container::parse(&bytes).unwrap();
        let mut original =
            crate::native_programs(original_container.part(crate::FourCC::DXIL).unwrap().data)
                .unwrap()
                .remove(0);
        attach(&mut original, &original_container).unwrap();
        let program = crate::spill::build(&original).unwrap();
        for primitive in [1u32, 2] {
            let mut bad = original.clone();
            if let crate::native::StageIo::Gs(ref mut gs) = bad.io {
                gs.input_primitive = primitive;
            }
            assert!(matches!(
                analyze(&original_container, &bad, &program),
                Err(ShaderError::Unsupported {
                    what: "geometry reads a vertex outside its input primitive",
                    ..
                })
            ));
            let shader = fixture_input_primitive(&bytes, primitive, 5)
                .expect("translate point/line GS input");
            let c = crate::Container::parse(&shader.dxil).unwrap();
            let info = parse_psv(c.part(crate::FourCC::PSV0).unwrap().data).unwrap();
            assert_eq!(info.input_primitive, primitive);
        }
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn accepts_line_and_triangle_adjacency_inputs() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        assert!(matches!(
            fixture_adjacency_mapped(&bytes, 6, 5, [3, 4, 5]),
            Err(ShaderError::Unsupported {
                what: "geometry reads a vertex outside its input primitive",
                ..
            })
        ));
        assert!(matches!(
            fixture_adjacency_mapped(&bytes, 3, 5, [1, 2, 3]),
            Err(ShaderError::Unsupported {
                what: "geometry reads a vertex outside its input primitive",
                ..
            })
        ));
        for primitive in [6u32, 7] {
            for output in [1u32, 3, 5] {
                let shader =
                    fixture_adjacency(&bytes, primitive, output).expect("translate adjacency GS");
                let c = crate::Container::parse(&shader.dxil).unwrap();
                let info = parse_psv(c.part(crate::FourCC::PSV0).unwrap().data).unwrap();
                assert_eq!(
                    (info.input_primitive, info.output_topology),
                    (primitive, output)
                );
            }
        }
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn translates_primitive_id_from_the_guest_gs_register() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let shader = fixture_primitive_id(&bytes).expect("translate GS primitive ID");
        assert_eq!(shader.stage, crate::HwStage::Gs);
        for reg in [0u32, 3, 4] {
            let error = fixture_system_input(&bytes, reg)
                .expect_err("unraised GS system input must not be zero-filled");
            assert!(
                matches!(
                    error,
                    ShaderError::Unsupported {
                        what: "an unrecognized geometry hardware input",
                        ..
                    }
                ),
                "v{reg}: {error}"
            );
        }
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn accepts_a_proven_linear_unconditional_jump() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        n.code.splice(0x30..0x30, 0xbf82_0000u32.to_le_bytes());
        let original = crate::spill::build(&n).unwrap();
        assert!(
            original.blocks.len() > 1,
            "fixture must contain distinct CFG blocks"
        );
        let proof = linearize(&original).expect("a single unconditional path");
        let plan = analyze(&c, &n, &proof).unwrap();
        let mut normalized = n.clone();
        normalize(&mut normalized, &proof, &plan).unwrap();
        let p = crate::spill::build(&normalized).unwrap();
        let st = crate::structure::structure(&p).unwrap();
        let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st)).unwrap();
        let io = crate::io::raise(&p, &n).unwrap();
        let shader = super::super::emit_with_retries(&c, &n, &p, &st, &io, &res).unwrap();
        assert_eq!(shader.stage, crate::HwStage::Gs);
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE with UV output"]
    fn flat_output_fixture_keeps_the_explicit_psv_mode() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let shader = fixture_flat_output(&bytes).unwrap();
        let c = crate::Container::parse(&shader.dxil).unwrap();
        let mut outputs =
            super::super::signature(c.part(crate::FourCC::OSG1).unwrap().data).unwrap();
        super::super::vertex_output_interpolation(
            c.part(crate::FourCC::PSV0).unwrap().data,
            &mut outputs,
        )
        .unwrap();
        let uv = outputs
            .iter()
            .find(|e| e.name == "TEXCOORD" && e.index == 2)
            .unwrap();
        assert_eq!(uv.interp, 1);
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn accepts_uniform_conditional_paths_with_equivalent_geometry() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        // if (s19 == 0) skip s19 = 1; a root-constant diamond with a phi.
        let code = [0xbf06_8013u32, 0xbf85_0001, 0xbe93_0381];
        n.code
            .splice(0x30..0x30, code.into_iter().flat_map(u32::to_le_bytes));
        let p = crate::spill::build(&n).unwrap();
        assert!(
            p.blocks
                .iter()
                .any(|b| matches!(b.exit, crate::ir::Exit::Branch { .. }))
        );
        assert!(
            p.blocks.iter().any(|b| !b.phis.is_empty()),
            "fixture must test a phi at the merge"
        );
        let (normalized, plan) =
            prepare(&c, &n, &p).expect("uniform branch with unchanged geometry");
        assert_eq!(
            plan.ops
                .values()
                .filter(|op| matches!(op, GeometryOp::Emit))
                .count(),
            3
        );
        let p = crate::spill::build(&normalized).unwrap();
        let st = crate::structure::structure(&p).unwrap();
        let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st)).unwrap();
        let io = crate::io::raise(&p, &n).unwrap();
        let shader = super::super::emit_with_retries(&c, &n, &p, &st, &io, &res).unwrap();
        assert_eq!(shader.stage, crate::HwStage::Gs);
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn refuses_wave_dependent_and_incomplete_conditional_paths() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut original = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut original, &c).unwrap();
        // Compare a lane mask through SCC; it is scalar but not draw-uniform.
        let mut wave = original.clone();
        let code = [0x7d84_0080u32, 0xbf06_806a, 0xbf85_0001, 0xbf80_0000];
        wave.code
            .splice(0x30..0x30, code.into_iter().flat_map(u32::to_le_bytes));
        let p = crate::spill::build(&wave).unwrap();
        assert!(matches!(
            prepare(&c, &wave, &p),
            Err(ShaderError::Unsupported {
                what: "geometry branch condition is not proven uniform and independent of hardware ABI",
                ..
            })
        ));
        // A root-uniform branch skips one output write on one path.
        let p = crate::spill::build(&original).unwrap();
        let plan = analyze(&c, &original, &p).unwrap();
        let at = plan
            .ops
            .iter()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Write(_)).then_some(at))
            .unwrap();
        let mut incomplete = original.clone();
        let code = [0xbf06_8013u32, 0xbf85_0002];
        incomplete
            .code
            .splice(at..at, code.into_iter().flat_map(u32::to_le_bytes));
        let p = crate::spill::build(&incomplete).unwrap();
        assert!(
            prepare(&c, &incomplete, &p).is_err(),
            "path with an incomplete output must be refused"
        );
        // The saved hardware wave input cannot control a host branch.
        let mut hardware = original.clone();
        let code = [0xbf06_8003u32, 0xbf85_0001, 0xbf80_0000];
        hardware
            .code
            .splice(0x30..0x30, code.into_iter().flat_map(u32::to_le_bytes));
        let p = crate::spill::build(&hardware).unwrap();
        assert!(
            prepare(&c, &hardware, &p).is_err(),
            "hardware wave data must not control a host branch"
        );
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn accepts_uniform_branch_local_output_writes() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let shader = fixture_uniform_branch(&bytes, "write")
            .expect("translate branch-local GS output writes");
        assert_eq!(shader.stage, crate::HwStage::Gs);
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn accepts_uniform_path_that_emits_no_vertices() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let original = crate::spill::build(&n).unwrap();
        let plan = analyze(&c, &n, &original).unwrap();
        let first = plan
            .ops
            .iter()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Write(_)).then_some(at))
            .unwrap();
        let done = plan
            .ops
            .iter()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Done).then_some(at))
            .unwrap();
        let skip = u16::try_from((done - first) / 4).unwrap();
        let shift_reg = n
            .layout
            .iter()
            .find(|r| r.root == crate::RootType::Constants && r.sgprs > 0)
            .unwrap()
            .user_data
            + 8;
        let diamond = [
            0xbf06_8000u32 | u32::from(shift_reg),
            0xbf85_0000 | u32::from(skip),
        ];
        n.code
            .splice(first..first, diamond.into_iter().flat_map(u32::to_le_bytes));
        let p = crate::spill::build(&n).unwrap();
        let (normalized, plan) = prepare(&c, &n, &p).expect("uniform cull path and emitting path");
        assert!(plan.ops.values().any(|op| matches!(op, GeometryOp::Emit)));
        let p = crate::spill::build(&normalized).unwrap();
        let st = crate::structure::structure(&p).unwrap();
        let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st)).unwrap();
        let io = crate::io::raise(&p, &n).unwrap();
        assert_eq!(
            super::super::emit_with_retries(&c, &n, &p, &st, &io, &res)
                .unwrap()
                .stage,
            crate::HwStage::Gs
        );
        assert_eq!(
            fixture_uniform_branch(&bytes, "cull").unwrap().stage,
            crate::HwStage::Gs
        );
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn refuses_wave_mask_count_as_geometry_output() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let p = crate::spill::build(&n).unwrap();
        let plan = analyze(&c, &n, &p).unwrap();
        let outputs = super::super::signature(c.part(crate::FourCC::OSG1).unwrap().data).unwrap();
        let id = outputs
            .iter()
            .position(|e| e.name == "TEXCOORD" && e.index == 0 && e.comp == 5)
            .unwrap();
        for (&at, op) in &plan.ops {
            if let GeometryOp::Write(words) = op {
                for w in words.iter().filter(|w| w.element == id && w.column == 0) {
                    n.code[at + 5 + w.source] = 30;
                }
            }
        }
        // Count lanes with primitive ID zero, then use the count as output.
        let code = [0x7d84_0480u32, 0xbe9e_106a, 0x7e3c_021e];
        n.code
            .splice(0x30..0x30, code.into_iter().flat_map(u32::to_le_bytes));
        n.vgprs = n.vgprs.max(31);
        let original = crate::spill::build(&n).unwrap();
        let result = prepare(&c, &n, &original).and_then(|(normalized, _)| {
            let p = crate::spill::build(&normalized)?;
            let st = crate::structure::structure(&p)?;
            let res = crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
            let io = crate::io::raise(&p, &n)?;
            super::super::emit_with_retries(&c, &n, &p, &st, &io, &res)
        });
        let error =
            result.expect_err("wave-dependent lane count must not silently become a GS output");
        eprintln!("wave-dependent GS rejection: {error}");
        assert!(matches!(
            error,
            ShaderError::Unsupported {
                what: "a lane mask read as data",
                ..
            }
        ));
    }

    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn refuses_exec_modified_without_a_branch() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let original = crate::spill::build(&n).unwrap();
        let plan = analyze(&c, &n, &original).unwrap();
        let first = plan
            .ops
            .iter()
            .find_map(|(&at, op)| matches!(op, GeometryOp::Write(_)).then_some(at))
            .unwrap();
        // Restrict EXEC using primitive ID, but do not branch around the output.
        n.code.splice(first..first, 0x7da4_0480u32.to_le_bytes());
        let masked = crate::spill::build(&n).unwrap();
        let error =
            prepare(&c, &n, &masked).expect_err("masked geometry without a branch must be refused");
        assert!(
            matches!(
                error,
                ShaderError::Unsupported {
                    what: "geometry changes EXEC after the merged-wave prologue",
                    ..
                }
            ),
            "unexpected refusal: {error}"
        );
    }

    #[test]
    #[ignore = "requires VICTORY_GS_CORPUS with local console shaders"]
    fn plans_every_local_gs_container() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_CORPUS").unwrap()).unwrap();
        let mut at = 0usize;
        let mut passed = 0usize;
        let mut failed = Vec::new();
        while at < bytes.len() {
            let size = u32::from_le_bytes(bytes[at + 24..at + 28].try_into().unwrap()) as usize;
            let c = crate::Container::parse(&bytes[at..at + size]).unwrap();
            let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
                .unwrap()
                .remove(0);
            let result = attach(&mut n, &c)
                .and_then(|()| crate::spill::build(&n))
                .and_then(|p| analyze(&c, &n, &p));
            match result {
                Ok(_) => passed += 1,
                Err(e) => failed.push((at, e.to_string())),
            }
            at += size;
        }
        eprintln!("GS ring plans passed={passed} failed={failed:?}");
        assert_eq!(at, bytes.len());
        assert_eq!(passed, 195);
        assert!(failed.is_empty());
    }
    #[test]
    #[ignore = "requires VICTORY_GS_FIXTURE pointing to a local console shader"]
    fn normalized_real_geometry_preserves_resource_tracking() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_FIXTURE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
            .unwrap()
            .remove(0);
        attach(&mut n, &c).unwrap();
        let original = crate::spill::build(&n).unwrap();
        let plan = analyze(&c, &n, &original).unwrap();
        let mut escaping = original.clone();
        let value = escaping.blocks[0]
            .insts
            .iter()
            .find(|i| i.machine.offset == 0x1c)
            .unwrap()
            .write(crate::ir::Reg::S(0))
            .unwrap();
        escaping.blocks[0]
            .insts
            .iter_mut()
            .find(|i| i.machine.offset == 0x90)
            .unwrap()
            .reads
            .push((crate::ir::Reg::S(0), value));
        assert!(
            normalize(&mut n.clone(), &escaping, &plan).is_err(),
            "escaping prologue data must be refused"
        );
        normalize(&mut n, &original, &plan).unwrap();
        let normalized = crate::spill::build(&n).unwrap();
        let st = crate::structure::structure(&normalized).unwrap();
        let io = crate::io::raise(&normalized, &n).unwrap();
        assert!(io.inputs.is_empty() && io.exports.is_empty());
        let resources = crate::resource::track(&normalized, &n.layout, n.stage, Some(&st)).unwrap();
        assert_eq!(resources.descriptors.len(), 1);
        assert!(resources.scalar.iter().all(|(site, _)| {
            normalized.blocks[site.0].insts[site.1].machine.offset != plan.system_load_offset
        }));
    }
    #[test]
    #[ignore = "requires VICTORY_GS_CORPUS with local console shaders"]
    fn normalizes_every_local_gs_container() {
        let bytes = std::fs::read(std::env::var_os("VICTORY_GS_CORPUS").unwrap()).unwrap();
        let (mut at, mut passed) = (0usize, 0usize);
        let mut failed = Vec::new();
        while at < bytes.len() {
            let size = u32::from_le_bytes(bytes[at + 24..at + 28].try_into().unwrap()) as usize;
            let c = crate::Container::parse(&bytes[at..at + size]).unwrap();
            let mut n = crate::native_programs(c.part(crate::FourCC::DXIL).unwrap().data)
                .unwrap()
                .remove(0);
            let result = (|| -> Result<(), ShaderError> {
                attach(&mut n, &c)?;
                let original = crate::spill::build(&n)?;
                let plan = analyze(&c, &n, &original)?;
                normalize(&mut n, &original, &plan)?;
                let p = crate::spill::build(&n)?;
                let st = crate::structure::structure(&p)?;
                crate::resource::track(&p, &n.layout, n.stage, Some(&st))?;
                Ok(())
            })();
            match result {
                Ok(()) => passed += 1,
                Err(e) => failed.push((at, e.to_string())),
            }
            at += size;
        }
        eprintln!("GS normalization passed={passed} failed={failed:?}");
        assert_eq!(at, bytes.len());
        assert_eq!(passed, 195);
        assert!(failed.is_empty());
    }
}
