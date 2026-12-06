//! Link mesh output signatures against the paired pixel program.
//! Removes only entire generic mesh outputs whose semantic is absent from
//! the paired pixel shader's declared ISG1 inputs (opt-in via
//! `LARP_MESH_DECLARED_PRUNE=1`). All `SV_*` system outputs and the pixel
//! shader signature itself are preserved unchanged.
use super::{
    HostShader,
    container::{self, SigElement},
    shader::Shader,
};
use crate::dxbc::u32_at;
use crate::{Container, FourCC, ShaderError};

/// Opt-in declared-signature pruning for mesh+pixel pipelines.
pub fn mesh_declared_prune_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_MESH_DECLARED_PRUNE").is_ok_and(|v| v.trim() == "1"))
}

/// Whether a translated mesh template exceeds the 32 KiB D3D12 mesh output limit.
fn mesh_requires_link(dxil: &[u8]) -> Result<bool, ShaderError> {
    let c = Container::parse(dxil)?;
    let p = c
        .part(FourCC::PSV0)
        .ok_or(ShaderError::Malformed("missing mesh PSV"))?
        .data;
    let limits = u32_at(p, 16)?;
    let bytes = |tag, limit: u32| -> Result<u64, ShaderError> {
        let Some(part) = c.part(tag) else {
            return Ok(0);
        };
        let data = part.data;
        let count = u32_at(data, 0)? as usize;
        let start = u32_at(data, 4)? as usize;
        let rows = data
            .get(start..)
            .and_then(|s| s.get(..count.checked_mul(32)?))
            .ok_or(ShaderError::Malformed("truncated mesh signature"))?;
        let scalars: u64 = rows
            .chunks_exact(32)
            .map(|r| u64::from(r[24].count_ones()))
            .sum();
        Ok(4 * scalars * u64::from(limit).next_multiple_of(32))
    };
    Ok(
        bytes(FourCC::OSG1, limits & 0xffff)? + bytes(FourCC::PSG1, limits >> 16)?
            > container::MESH_OUTPUT_LIMIT,
    )
}

fn declared_inputs(pixel: &[u8]) -> Result<Vec<SigElement>, ShaderError> {
    let c = Container::parse(pixel)?;
    let part = c
        .part(FourCC::ISG1)
        .ok_or(ShaderError::Malformed("missing pixel ISG1"))?;
    let mut inputs = super::signature(part.data)?;
    for i in &mut inputs {
        i.usage = u8::MAX;
    }
    Ok(inputs)
}

fn keep_declared(output: &SigElement, inputs: &[SigElement]) -> bool {
    output.kind != 0
        || output.name.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("SV_"))
        || inputs
            .iter()
            .any(|i| i.index == output.index && i.name.eq_ignore_ascii_case(&output.name))
}

fn outputs(c: &Container<'_>, tag: FourCC) -> Result<Vec<SigElement>, ShaderError> {
    c.part(tag)
        .map(|p| super::signature(p.data))
        .transpose()
        .map(Option::unwrap_or_default)
}

/// Nonzero only if at least one complete generic mesh output can be removed.
pub fn mesh_declared_savings(mesh: &[u8], pixel: &[u8]) -> Result<u64, ShaderError> {
    if mesh_requires_link(mesh)? {
        return Ok(0);
    }
    let c = Container::parse(mesh)?;
    if !outputs(&c, FourCC::ISG1)?.is_empty() {
        return Ok(0);
    }
    let inputs = declared_inputs(pixel)?;
    let p = c
        .part(FourCC::PSV0)
        .ok_or(ShaderError::Malformed("missing mesh PSV"))?
        .data;
    let limits = u32_at(p, 16)?;
    let v = outputs(&c, FourCC::OSG1)?;
    let q = outputs(&c, FourCC::PSG1)?;
    let bytes = |els: &[SigElement], limit: u32| -> u64 {
        4 * els
            .iter()
            .filter(|e| !keep_declared(e, &inputs))
            .map(|e| u64::from(e.cols))
            .sum::<u64>()
            * u64::from(limit).next_multiple_of(32)
    };
    Ok(bytes(&v, limits & 0xffff) + bytes(&q, limits >> 16))
}

/// Translate the mesh shader with declared-signature pruning. Preserves the original PS.
pub fn link_mesh_declared(source: &[u8], pixel: &[u8]) -> Result<HostShader, ShaderError> {
    let inputs = declared_inputs(pixel)?;
    let linked = scoped_translate(source, inputs)?;
    if mesh_requires_link(&linked.dxil)? {
        return Err(ShaderError::Unsupported { offset: 0, what: "a linked mesh program over the output limit" });
    }
    Ok(linked)
}

/// Verify exact retained signatures and fixed mesh geometry metadata before
/// submitting a pruned variant. All system outputs are preserved. `linked`
/// comes from [`link_mesh_declared`], which already checked its output size.
pub fn mesh_declared_contract(
    base: &[u8],
    linked: &[u8],
    pixel: &[u8],
) -> Result<bool, ShaderError> {
    let a = Container::parse(base)?;
    let b = Container::parse(linked)?;
    let inputs = declared_inputs(pixel)?;
    for tag in [FourCC::OSG1, FourCC::PSG1] {
        let expected: Vec<_> = outputs(&a, tag)?
            .into_iter()
            .filter(|o| keep_declared(o, &inputs))
            .collect();
        if outputs(&b, tag)? != expected {
            return Ok(false);
        }
    }
    let ap = a
        .part(FourCC::PSV0)
        .ok_or(ShaderError::Malformed("missing mesh PSV"))?
        .data;
    let bp = b
        .part(FourCC::PSV0)
        .ok_or(ShaderError::Malformed("missing mesh PSV"))?
        .data;
    if ap.len() < 52 || bp.len() < 52 || u32_at(ap, 0)? != 48 || u32_at(bp, 0)? != 48 {
        return Ok(false);
    }
    Ok(ap[4..30] == bp[4..30]
        && ap[31..33] == bp[31..33]
        && ap[35..36] == bp[35..36]
        && ap[37..52] == bp[37..52]
        && outputs(&a, FourCC::ISG1)? == outputs(&b, FourCC::ISG1)?)
}

thread_local! {
    /// The paired pixel shader's declared inputs while [`link_mesh_declared`]
    /// translates; `None` (no linking) for every other translation.
    static INPUTS: std::cell::RefCell<Option<Vec<SigElement>>> = const { std::cell::RefCell::new(None) };
}

fn scoped_translate(source: &[u8], inputs: Vec<SigElement>) -> Result<HostShader, ShaderError> {
    struct Restore(Option<Vec<SigElement>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            INPUTS.set(self.0.take());
        }
    }
    let _restore = Restore(INPUTS.replace(Some(inputs)));
    super::translate(source)
}

pub(super) fn apply(shader: &mut Shader) -> Result<(), &'static str> {
    INPUTS.with_borrow(|scope| match scope {
        Some(inputs) if shader.mesh.is_some() => link_outputs(shader, inputs),
        _ => Ok(()),
    })
}

fn link_outputs(shader: &mut Shader, inputs: &[SigElement]) -> Result<(), &'static str> {
    let prune = |outputs: &mut Vec<SigElement>| {
        let mut map = Vec::with_capacity(outputs.len());
        let mut next = 0;
        outputs.retain_mut(|o| {
            if !keep_declared(o, inputs) {
                o.cols = 0;
            }
            let keep = o.cols != 0;
            map.push(keep.then_some((next, o.cols)));
            next += u32::from(keep);
            keep
        });
        map
    };
    let vertex = prune(&mut shader.outputs);
    let primitive = prune(&mut shader.prims);
    shader.m.link_signature_ops(&vertex, &primitive)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sig(name: &str, index: u32, kind: u8) -> SigElement {
        SigElement {
            name: name.into(),
            index,
            kind,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0,
            half: false,
        }
    }
    #[test]
    fn declared_semantics_preserve_unused_inputs_and_system_outputs() {
        let inputs = vec![sig("TEXCOORD", 1, 0)];
        assert!(keep_declared(&sig("texcoord", 1, 0), &inputs));
        assert!(!keep_declared(&sig("TEXCOORD", 2, 0), &inputs));
        assert!(keep_declared(&sig("SV_Position", 0, 3), &[]));
        assert!(keep_declared(&sig("sv_unknown", 0, 0), &[]));
        assert!(!keep_declared(&sig("COLOR", 0, 0), &inputs));
    }
    #[test]
    fn declared_contract_rejects_geometry_and_retained_signature_changes() {
        let mut position = sig("SV_Position", 0, 3);
        position.row = Some(0);
        let mut uv = sig("TEXCOORD", 0, 0);
        uv.row = Some(1);
        let mut unused = sig("COLOR", 0, 0);
        unused.row = Some(2);
        let input = container::signature(&[uv.clone()], true);
        let pixel = container::build(&[(b"ISG1", input.as_slice())]);
        let mesh = |els: &[SigElement], primitives: u16| {
            let signature = container::signature(els, false);
            let mut psv = [0u8; 52];
            psv[..4].copy_from_slice(&48u32.to_le_bytes());
            psv[16..18].copy_from_slice(&128u16.to_le_bytes());
            psv[18..20].copy_from_slice(&primitives.to_le_bytes());
            psv[28] = 13;
            psv[31] = 2;
            psv[33] = els.len() as u8;
            psv[36] = els.len() as u8;
            psv[40..44].copy_from_slice(&128u32.to_le_bytes());
            container::build(&[(b"PSV0", &psv[..]), (b"OSG1", signature.as_slice())])
        };
        let base = mesh(&[position.clone(), uv.clone(), unused], 128);
        let good = mesh(&[position.clone(), uv.clone()], 128);
        assert_eq!(mesh_declared_savings(&base, &pixel).unwrap(), 2048);
        assert!(mesh_declared_contract(&base, &good, &pixel).unwrap());
        assert!(!mesh_declared_contract(&base, &mesh(&[position.clone(), uv.clone()], 64), &pixel).unwrap());
        assert!(!mesh_declared_contract(&base, &mesh(&[position.clone()], 128), &pixel).unwrap());
        uv.cols = 2;
        assert!(!mesh_declared_contract(&base, &mesh(&[position, uv], 128), &pixel).unwrap());
    }
}
