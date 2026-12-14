//! Builds labels on a background thread so the UI stays responsive. Only the newest request
//! is built; older ones still queued are skipped.

use crate::font::LabelFont;
use crate::geometry::{build_label, LabelModel};
use crate::mesh::Mesh;
use crate::params::{MagnetMount, MagnetShape, Params};
use crate::poly2d::{self, Shape};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub struct Job {
    pub generation: u64,
    pub params: Params,
    pub font: LabelFont,
}

pub struct Built {
    pub generation: u64,
    pub params: Params,
    pub result: Result<Arc<LabelModel>, String>,
    /// Stand-in magnets shown inside the pockets.
    pub ghosts: Mesh,
}

pub struct Worker {
    tx: Sender<Job>,
    pub rx: Receiver<Built>,
}

impl Worker {
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Worker {
        let (tx, job_rx) = channel::<Job>();
        let (done_tx, rx) = channel::<Built>();
        std::thread::Builder::new()
            .name("label-builder".into())
            .spawn(move || {
                while let Ok(mut job) = job_rx.recv() {
                    while let Ok(newer) = job_rx.try_recv() {
                        job = newer;
                    }
                    let built = build(job);
                    if done_tx.send(built).is_err() {
                        break;
                    }
                    wake();
                }
            })
            .expect("start builder thread");
        Worker { tx, rx }
    }

    pub fn request(&self, job: Job) {
        let _ = self.tx.send(job);
    }
}

pub fn build(job: Job) -> Built {
    let result = std::panic::catch_unwind(|| build_label(&job.params, &job.font))
        .unwrap_or_else(|_| Err("the geometry builder crashed".into()))
        .map(Arc::new);
    let ghosts = match &result {
        Ok(m) => ghost_magnets(&job.params, &m.stats.mag_positions, m.stats.cavity_z_max),
        Err(_) => Mesh::default(),
    };
    Built { generation: job.generation, params: job.params, result, ghosts }
}

/// Magnets as the preview shows them: embedded ones rest on the pocket floor, inserted ones
/// are pressed up against the pocket roof.
pub fn ghost_magnets(p: &Params, positions: &[f64], cavity_z_max: f64) -> Mesh {
    let mut m = Mesh::default();
    if !p.enable_magnets {
        return m;
    }
    let t = p.mag_thickness();
    let zc = if p.magnet_mount == MagnetMount::Inserted { cavity_z_max - t / 2.0 } else { p.mag_floor + t / 2.0 };
    for &x in positions {
        let ring = match p.magnet_shape {
            MagnetShape::Cylinder => poly2d::cylinder_ring(x, 0.0, p.mag_diam / 2.0, 32),
            MagnetShape::Rectangle => poly2d::rect_ring(x, 0.0, p.mag_len, p.mag_wid),
        };
        m.append(&poly2d::extrude(&[Shape::simple(ring)], zc - t / 2.0, zc + t / 2.0));
    }
    m
}
