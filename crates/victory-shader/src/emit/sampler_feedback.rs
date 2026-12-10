//! Opt-in native MinMip feedback at one translated sampling instruction.
use std::cell::Cell;

use super::bitcode::{Attr, Term, V, pred};
use super::{HostShader, ShaderError, shader::Shader};

/// An explicit-LOD 2D pixel sample and its feedback descriptor.
#[derive(Clone, Copy, Debug)]
pub struct SamplerFeedback {
    /// Byte offset in the native program.
    pub instruction: usize,
    /// Host shader-visible heap index of the sampled texture.
    pub texture_descriptor: u32,
    /// Host shader-visible heap index of the paired MinMip feedback UAV.
    pub descriptor: u32,
}

thread_local! {
    static SITE: Cell<Option<SamplerFeedback>> = const { Cell::new(None) };
    static EMITTED: Cell<bool> = const { Cell::new(false) };
}

/// Translate one pixel shader variant that writes MinMip sampling feedback.
///
/// The caller must execute this variant only on a feedback-capable device
/// and bind a feedback UAV paired with the exact source texture at this
/// sample for every executing lane. The descriptor must stay live and in
/// UAV state for the execution. Keep this variant outside ordinary shader
/// caches because the descriptor index is embedded in the code.
pub fn translate_with_sampler_feedback(
    container: &[u8],
    target: SamplerFeedback,
) -> Result<HostShader, ShaderError> {
    with_site(target, || super::translate(container))
}

pub(super) fn with_site(
    target: SamplerFeedback,
    emit: impl FnOnce() -> Result<HostShader, ShaderError>,
) -> Result<HostShader, ShaderError> {
    struct Restore(Option<SamplerFeedback>, bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            SITE.set(self.0);
            EMITTED.set(self.1);
        }
    }
    let _restore = Restore(SITE.replace(Some(target)), EMITTED.replace(false));
    let out = emit()?;
    if !EMITTED.get() {
        return Err(ShaderError::Unsupported {
            offset: target.instruction,
            what: "sampler feedback requires an unguarded explicit-LOD 2D pixel sample",
        });
    }
    Ok(out)
}

pub(super) fn emitted(yes: bool) {
    if SITE.get().is_some() {
        EMITTED.set(yes);
    }
}

pub(super) fn at(offset: usize) -> Option<SamplerFeedback> {
    SITE.get().filter(|target| target.instruction == offset)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write_if_target(
    shader: &mut Shader,
    block: usize,
    target: SamplerFeedback,
    texture_index: V,
    texture: V,
    sampler: V,
    coords: [V; 4],
    lod: V,
) -> usize {
    let expected = shader.m.i32(target.texture_descriptor);
    let matches_target = shader.m.cmp(block, pred::EQ, texture_index, expected);
    let write = shader.m.new_block();
    let next = shader.m.new_block();
    shader
        .m
        .terminate(block, Term::CondBr(matches_target, write, next));
    // Match DXC's SM 6.6 heap handle for FeedbackTexture2D<MinMip>.
    const FEEDBACK_2D_UAV: (u32, u32) = (0x1011, 0);
    let slot = shader.m.i32(target.descriptor);
    let feedback = shader.heap_handle_at(write, slot, false, false, FEEDBACK_2D_UAV, true);
    let [u, v, unused_z, unused_w] = coords;
    shader.op(
        write,
        "writeSamplerFeedbackLevel",
        Attr::NoUnwind,
        shader.t.void,
        176,
        &[feedback, texture, sampler, u, v, unused_z, unused_w, lod],
    );
    shader.sampler_feedback = true;
    shader.m.terminate(write, Term::Br(next));
    next
}
