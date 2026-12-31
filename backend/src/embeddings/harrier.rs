#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) use windows::Engine;

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(super) struct Engine;

#[cfg(not(all(windows, target_arch = "x86_64")))]
impl Engine {
    pub(super) fn load(_: super::Device) -> anyhow::Result<Self> {
        anyhow::bail!("the configured Harrier embedding runtime requires Windows x64")
    }

    pub(super) fn embed(&mut self, _: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        anyhow::bail!("Harrier embeddings are unavailable")
    }
}
