// Port of the parts of Shared::init and Gpu::collect from linux/btop_collect.cpp that go over all gpus (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The gpus of Linux, source by source: NVIDIA, AMD by ROCm or else by sysfs, Intel. Each source has its cards beside each
//! other in `GpuData::gpus`, in this order. Doubles become integers as on x86-64 (`long_x86_64`), the only machine for
//! which btop has this code; so one recording of btop holds for the tests on every machine.

mod amd_sysfs;
mod dynlib;
mod intel;
mod intel_names;
mod nvml;
mod perf;
mod rsmi;

use std::path::{Path, PathBuf};

use super::gpu::GpuData;
use crate::config::Config;
use amd_sysfs::AmdSysfs;
use intel::{Intel, Perf};
use nvml::Nvml;
use rsmi::Rsmi;

/// The sources, whose libraries a test can answer for
pub struct Sources<N: nvml::Calls, R: rsmi::Calls, P: Perf> {
    nvml: Option<Nvml<N>>,
    rsmi: Option<Rsmi<R>>,
    sysfs: Option<AmdSysfs>,
    intel: Option<Intel<P>>,
}

impl<N: nvml::Calls, R: rsmi::Calls, P: Perf> Default for Sources<N, R, P> {
    fn default() -> Self {
        Self {
            nvml: None,
            rsmi: None,
            sysfs: None,
            intel: None,
        }
    }
}

impl<N: nvml::Calls, R: rsmi::Calls, P: Perf> Sources<N, R, P> {
    /// The gpu part of btop's `Shared::init`: the cards of the makers in `shown_gpus`, read once. A library is looked
    /// for only if its maker is wanted
    pub fn init(
        cfg: &Config,
        data: &mut GpuData,
        nvml: impl FnOnce() -> Option<N>,
        rsmi: impl FnOnce() -> Option<R>,
        perf: P,
        drm_nodes: &[PathBuf],
        sys: &Path,
    ) -> Self {
        let shown = cfg.get_s("shown_gpus");
        let mut sources = Self::default();
        if shown.contains("nvidia") {
            sources.nvml = nvml().and_then(|calls| Nvml::init(calls, data, cfg));
        }
        if shown.contains("amd") {
            sources.rsmi = rsmi().and_then(|calls| Rsmi::init(calls, data, cfg));
            if sources.rsmi.is_none() {
                sources.sysfs = AmdSysfs::init(drm_nodes, data);
            }
        }
        if shown.contains("intel") {
            sources.intel = Intel::init(perf, drm_nodes, sys, data);
        }
        sources
    }

    /// The readings of `Gpu::collect`
    pub fn collect(&mut self, data: &mut GpuData, cfg: &Config) {
        let mut rest = &mut data.gpus[..];
        if let Some(nvml) = &mut self.nvml {
            nvml.collect(
                rest.split_off_mut(..nvml.device_count())
                    .unwrap_or_default(),
                cfg,
            );
        }
        if let Some(rsmi) = &self.rsmi {
            rsmi.collect(
                rest.split_off_mut(..rsmi.device_count())
                    .unwrap_or_default(),
                cfg,
            );
        }
        if let Some(sysfs) = &self.sysfs {
            sysfs.collect(
                rest.split_off_mut(..sysfs.device_count())
                    .unwrap_or_default(),
            );
        }
        if let (Some(intel), Some(gpu)) = (&mut self.intel, rest.first_mut()) {
            intel.collect(gpu);
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(nvml) = self.nvml.take() {
            nvml.shutdown();
        }
        if let Some(rsmi) = self.rsmi.take() {
            rsmi.shutdown();
        }
        if let Some(intel) = self.intel.take() {
            intel.shutdown();
        }
    }
}

/// The entries of /sys/class/drm, in the order in which the system lists them, as in btop
fn drm_nodes(root: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

/// btop's `Gpu` collectors on Linux
#[derive(Default)]
pub struct GpuCollector {
    pub data: GpuData,
    sources: Sources<nvml::Driver, rsmi::Driver, perf::Kernel>,
}

impl GpuCollector {
    /// The gpu part of btop's `Shared::init`, first collect included
    pub fn new(cfg: &Config) -> Self {
        let mut data = GpuData {
            linux: true,
            ..GpuData::default()
        };
        let sys = Path::new("/sys");
        let nodes = drm_nodes(&sys.join("class/drm"));
        let sources = Sources::init(
            cfg,
            &mut data,
            nvml::Driver::load,
            rsmi::Driver::load,
            perf::Kernel,
            &nodes,
            sys,
        );
        Self { data, sources }
    }

    /// btop's `Gpu::collect`. <width> is `Gpu::width`
    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) {
        if no_update && !self.data.gpus.is_empty() {
            return;
        }
        self.sources.collect(&mut self.data, cfg);
        self.data.finish(width);
    }

    /// btop's `clean_quit`: the libraries are told
    pub fn shutdown(&mut self) {
        self.sources.shutdown();
    }
}

#[cfg(test)]
mod tests;
