// Port of btop.cpp's `Runner` namespace (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! Draw the shown boxes. btop collects and draws in a secondary thread that the main loop triggers; rtop does it on
//! the main thread (`App::run` collects first), in the same order and with the same output.

use crate::collect::gpu::GpuData;
use crate::collect::proc::ProcList;
use crate::collect::{CpuCollector, MemCollector, NetCollector};
use crate::draw::{Draw, Env, banner_gen};
use crate::menu::uncolor;
use crate::tools::{cout, fx, mv, term};

/// The arguments of btop's `Runner::run`
#[derive(Clone, Copy)]
pub struct RunConf<'a> {
    /// A box, "all" or "clock"
    pub which: &'a str,
    pub no_update: bool,
    /// A replay with no line left (collect/replay.rs): the boxes draw as for `no_update`
    pub frozen: bool,
    pub force_redraw: bool,
    /// btop's `Global::overlay`: the open menu
    pub overlay: &'a str,
    /// Keep drawing the boxes behind the menu
    pub background_update: bool,
}

/// What the collectors hold for the boxes to draw
#[derive(Clone, Copy)]
pub struct Collected<'a> {
    pub cpu: Option<&'a CpuCollector>,
    pub gpus: &'a GpuData,
    pub mem: Option<&'a MemCollector>,
    pub net: Option<&'a NetCollector>,
    pub procs: &'a ProcList,
}

#[derive(Default)]
pub struct Runner {
    pub empty_bg: String,
    /// `Runner::redraw`, set by `calcSizes`
    pub redraw: bool,
    pub pause_output: bool,
    /// The last frame's text. Its room is kept: a new one for each frame, on whatever core the thread is then, leaves
    /// freed pages in malloc for every core (macOS on Intel)
    output: String,
}

impl Runner {
    pub fn new() -> Self {
        Self::default()
    }

    /// `Runner::run(box, no_update, force_redraw)`. `boxes` is `Config::current_boxes`; `clock` is `Global::clock`.
    pub fn run(&mut self, draw: &mut Draw, env: &Env, data: Collected, conf: RunConf) {
        let Collected {
            cpu,
            gpus,
            mem,
            net,
            procs,
        } = data;
        let RunConf {
            which,
            no_update,
            frozen,
            force_redraw,
            overlay,
            background_update,
        } = conf;
        let data_same = no_update || frozen;
        let term_sync = env.cfg.get_b("terminal_sync");
        let (sync_start, sync_end) = if term_sync {
            (term::SYNC_START, term::SYNC_END)
        } else {
            ("", "")
        };
        if which == "clock" {
            cout(&format!("{sync_start}{}{sync_end}", draw.clock.out));
            return;
        }

        let boxes: Vec<String> = if which == "all" {
            env.cfg.current_boxes.clone()
        } else {
            vec![which.to_string()]
        };
        let clock = draw.clock.out.clone();
        let mut output = std::mem::take(&mut self.output);
        output.clear();
        output += sync_start;
        let start = output.len();

        //? GPU panels named in the boxes
        let gpu_panels: Vec<usize> = boxes
            .iter()
            .filter(|b| b.starts_with("gpu"))
            .map(|b| (b.as_bytes()[b.len() - 1] - b'0') as usize)
            .collect();

        //? CPU
        if let Some(cpu) = cpu
            && boxes.iter().any(|b| b == "cpu")
            && !self.pause_output
        {
            output += &draw.cpu_draw(env, cpu, gpus, force_redraw, data_same);
        }
        //? GPU
        if !self.pause_output {
            for (i, &panel) in gpu_panels.iter().enumerate() {
                if let Some(gpu) = gpus.gpus.get(panel) {
                    output += &draw.gpu_draw(env, gpu, i, force_redraw, data_same);
                }
            }
        }
        //? MEM
        if let Some(mem) = mem
            && boxes.iter().any(|b| b == "mem")
            && !self.pause_output
        {
            output += &draw.mem_draw(env, mem, force_redraw, data_same);
        }
        //? NET
        if let Some(net) = net
            && boxes.iter().any(|b| b == "net")
            && !self.pause_output
        {
            output += &draw.net_draw(env, net, force_redraw, data_same);
        }
        //? PROC
        // After a reload the old list of boxes stays, as in btop. When the file no longer has the process box, it is still
        // in that list and has no height: btop aborts there
        if boxes.iter().any(|b| b == "proc") && draw.proc_.shown && !self.pause_output {
            output += &draw.proc_draw(env, procs, force_redraw, data_same);
        }

        if self.redraw || force_redraw {
            self.empty_bg.clear();
            self.redraw = false;
        }

        if !self.pause_output {
            output += &clock;
        }
        if !overlay.is_empty() && !background_update {
            self.pause_output = true;
        }
        if output.len() == start && !self.pause_output {
            if self.empty_bg.is_empty() {
                let x = env.term_width / 2 - 10;
                let y = env.term_height / 2 - 10;
                output += term::CLEAR;
                let th = env.theme;
                let (title, b, hi, main) = (th.c("title"), fx::B, th.c("hi_fg"), th.c("main_fg"));
                self.empty_bg = format!(
                    "{}{}{title}{b}No boxes shown!{}{hi}1 {main}| Show CPU box{}{hi}2 {main}| Show MEM box\
                     {}{hi}3 {main}| Show NET box{}{hi}4 {main}| Show PROC box{}{hi}5-0 {main}| Show GPU boxes\
                     {}{hi}esc {main}| Show menu{}{hi}q {main}| Quit",
                    banner_gen(&mut draw.banner, env, y, 0, true, false),
                    mv::to(y + 6, x),
                    mv::to(y + 8, x),
                    mv::to(y + 9, x),
                    mv::to(y + 10, x),
                    mv::to(y + 11, x),
                    mv::to(y + 12, x - 2),
                    mv::to(y + 13, x - 2),
                    mv::to(y + 14, x),
                );
            }
            output += &self.empty_bg;
        }

        //? If overlay isn't empty, print output without color and then print overlay on top
        if !overlay.is_empty() {
            if output.len() > start {
                let plain = uncolor(&output[start..]);
                output.truncate(start);
                output += fx::UB;
                output += env.theme.c("inactive_fg");
                output += &plain;
            }
            output += overlay;
        }
        output += sync_end;
        cout(&output);
        self.output = output;
    }
}
