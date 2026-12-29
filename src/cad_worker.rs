//! Фоновый рабочий поток пересчёта B-Rep через OpenCascade и генерации треугольной сетки.
//! Интерфейс остаётся отзывчивым, пока ядро выполняет тяжёлые булевы операции и скругления.

use crate::mesh::RenderMesh;
use crate::model::{CadEngine, FeatureKind, Part, Plane, SketchSupport};
use glam::DVec3;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Результат шага или полного пересчёта, возвращаемый из фонового потока в интерфейс.
pub struct CadUpdate {
    pub gen_id: u64,
    pub mesh: Arc<RenderMesh>,
    pub has_body: bool,
    pub errors: Vec<(u64, Option<String>)>,
    pub feature_edges: Vec<(u64, Vec<DVec3>)>,
    pub edge_dirs: BTreeMap<u64, Vec<DVec3>>,
    pub sketch_planes: Vec<(u64, Plane, Option<SketchSupport>)>,
    pub pending: Option<(usize, String)>,
}

enum CadRequest {
    Rebuild {
        gen_id: u64,
        part: Part,
        stop_before: Option<u64>,
    },
    RebuildSync {
        gen_id: u64,
        part: Part,
        stop_before: Option<u64>,
        reply: mpsc::Sender<CadUpdate>,
    },
    Export {
        part: Part,
        stop_before: Option<u64>,
        path: String,
        format: crate::export::ExportFormat,
        reply: mpsc::Sender<Result<(), String>>,
    },
}

/// Управляет выделенным потоком OpenCascade.
pub struct CadWorker {
    tx: mpsc::Sender<CadRequest>,
    rx: mpsc::Receiver<CadUpdate>,
    latest_gen: Arc<AtomicU64>,
}

fn collect_update(
    gen_id: u64,
    part: &Part,
    mesh: Arc<RenderMesh>,
    has_body: bool,
    pending: Option<(usize, String)>,
) -> CadUpdate {
    let mut errors = Vec::with_capacity(part.features.len());
    let mut feature_edges = Vec::new();
    let mut sketch_planes = Vec::new();
    for f in &part.features {
        errors.push((f.id, f.error.clone()));
        match &f.kind {
            FeatureKind::Fillet { edges, .. } | FeatureKind::Chamfer { edges, .. } => {
                feature_edges.push((f.id, edges.clone()));
            }
            FeatureKind::Sketch(s) => {
                sketch_planes.push((f.id, s.plane, s.support));
            }
            FeatureKind::Boss { .. }
            | FeatureKind::ThinBoss { .. }
            | FeatureKind::Revolve { .. }
            | FeatureKind::Helix { .. }
            | FeatureKind::Sweep { .. }
            | FeatureKind::Cut { .. }
            | FeatureKind::Boolean { .. }
            | FeatureKind::ImportBody { .. }
            | FeatureKind::ImportSolidWorks { .. }
            | FeatureKind::LinearPattern { .. }
            | FeatureKind::CircularPattern { .. }
            | FeatureKind::Mirror { .. }
            | FeatureKind::Plane(_) => {}
        }
    }
    CadUpdate {
        gen_id,
        mesh,
        has_body,
        errors,
        feature_edges,
        edge_dirs: part.edge_dirs.clone(),
        sketch_planes,
        pending,
    }
}

impl CadWorker {
    pub fn start(ctx: eframe::egui::Context) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<CadRequest>();
        let (upd_tx, upd_rx) = mpsc::channel::<CadUpdate>();
        let latest_gen = Arc::new(AtomicU64::new(0));
        let worker_gen = latest_gen.clone();

        std::thread::spawn(move || {
            let mut engine = CadEngine::default();
            while let Ok(first) = req_rx.recv() {
                // Оставляем только самое свежее фоновое задание Rebuild, а синхронные/экспортные обрабатываем по очереди.
                let mut queue = Vec::new();
                let mut latest_rebuild: Option<(u64, Part, Option<u64>)> = None;
                let mut push_req = |req: CadRequest| match req {
                    CadRequest::Rebuild { gen_id, part, stop_before } => {
                        latest_rebuild = Some((gen_id, part, stop_before));
                    }
                    other => queue.push(other),
                };
                push_req(first);
                while let Ok(req) = req_rx.try_recv() {
                    push_req(req);
                }

                for req in queue {
                    match req {
                        CadRequest::RebuildSync { gen_id, mut part, stop_before, reply } => {
                            let has_body = engine.rebuild(&mut part, stop_before).is_some();
                            let mesh = engine.mesh(&part, stop_before);
                            let _ = reply.send(collect_update(gen_id, &part, mesh, has_body, None));
                        }
                        CadRequest::Export { mut part, stop_before, path, format, reply } => {
                            let res = engine.export(&mut part, stop_before, &path, format);
                            let _ = reply.send(res);
                        }
                        CadRequest::Rebuild { .. } => {}
                    }
                }

                if let Some((gen_id, mut part, stop_before)) = latest_rebuild {
                    loop {
                        if worker_gen.load(Ordering::SeqCst) != gen_id {
                            break;
                        }
                        let batch_start = Instant::now();
                        let (mut shape, mut pending) = engine.rebuild_step(&mut part, stop_before, 1);
                        while pending.is_some()
                            && batch_start.elapsed() < Duration::from_millis(250)
                            && worker_gen.load(Ordering::SeqCst) == gen_id
                        {
                            let step = engine.rebuild_step(&mut part, stop_before, 1);
                            shape = step.0;
                            pending = step.1;
                        }
                        if worker_gen.load(Ordering::SeqCst) != gen_id {
                            break;
                        }
                        let pending_info = pending.map(|i| {
                            let name = part.features.get(i).map_or_else(String::new, |f| f.name.clone());
                            (i, name)
                        });
                        let done = pending_info.is_none();
                        let mesh = if done {
                            engine.mesh(&part, stop_before)
                        } else {
                            engine.preview_mesh(&part, stop_before)
                        };
                        let upd = collect_update(gen_id, &part, mesh, shape.is_some(), pending_info);
                        if upd_tx.send(upd).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                        if done {
                            break;
                        }
                    }
                }
            }
        });

        Self { tx: req_tx, rx: upd_rx, latest_gen }
    }

    pub fn request_rebuild(&self, gen_id: u64, part: Part, stop_before: Option<u64>) {
        self.latest_gen.store(gen_id, Ordering::SeqCst);
        let _ = self.tx.send(CadRequest::Rebuild { gen_id, part, stop_before });
    }

    pub fn rebuild_sync(&self, gen_id: u64, part: Part, stop_before: Option<u64>) -> Option<CadUpdate> {
        self.latest_gen.store(gen_id, Ordering::SeqCst);
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx.send(CadRequest::RebuildSync { gen_id, part, stop_before, reply: reply_tx }).ok()?;
        reply_rx.recv().ok()
    }

    pub fn export(
        &self,
        part: Part,
        stop_before: Option<u64>,
        path: String,
        format: crate::export::ExportFormat,
    ) -> Result<(), String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(CadRequest::Export { part, stop_before, path, format, reply: reply_tx })
            .map_err(|_| "рабочий поток ядра остановлен".to_string())?;
        reply_rx.recv().map_err(|_| "рабочий поток ядра не ответил".to_string())?
    }

    pub fn try_recv(&self) -> Option<CadUpdate> {
        self.rx.try_recv().ok()
    }
}
