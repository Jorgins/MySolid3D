//! Типизированные команды внешнего API (см. `docs/API.md`).
//! Обеспечивают строгий разбор JSON через `serde` с сохранением совместимости со всеми форматами.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum PlaneSpec {
    Named(String),
    Custom { origin: [f64; 3], normal: [f64; 3] },
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ColorSpec {
    Rgb([u8; 3]),
    Hex(String),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ApiCommand {
    Help,
    State,
    New,
    Open {
        path: String,
    },
    ImportSldprt {
        path: String,
        as_tree: Option<bool>,
        into_current: Option<bool>,
    },
    Rollback {
        feature_id: Option<u64>,
        step: Option<usize>,
    },
    Save {
        path: Option<String>,
    },
    Export {
        path: String,
        format: Option<String>,
    },
    AddSketch {
        face: Option<usize>,
        plane: Option<PlaneSpec>,
        plane_id: Option<u64>,
        offset: Option<f64>,
        name: Option<String>,
    },
    AddPlane {
        points: Option<Vec<[f64; 3]>>,
        point: Option<[f64; 3]>,
        line: Option<[[f64; 3]; 2]>,
        name: Option<String>,
    },
    SketchAdd {
        sketch: u64,
        shape: Option<Value>,
        shapes: Option<Vec<Value>>,
    },
    SketchRemoveShape {
        sketch: u64,
        index: usize,
    },
    SketchTransform {
        sketch: u64,
        index: usize,
        op: String,
        dx: Option<f64>,
        dy: Option<f64>,
        angle: Option<f64>,
        factor: Option<f64>,
        about: Option<[f64; 2]>,
    },
    SketchConstruction {
        sketch: u64,
        shape: usize,
        segment: usize,
        on: Option<bool>,
    },
    SketchImportSvg {
        sketch: u64,
        svg: Option<String>,
        path: Option<String>,
    },
    Boss {
        sketch: u64,
        depth: f64,
        flip: Option<bool>,
        both: Option<bool>,
        depth2: Option<f64>,
        separate: Option<bool>,
        start_offset: Option<f64>,
        start_vertex: Option<[f64; 3]>,
        regions: Option<Vec<usize>>,
        name: Option<String>,
    },
    Revolve {
        sketch: u64,
        /// Ось вращения: "sketch_x", "sketch_y", "global_z", или "segment" (тогда нужен axis_shape/axis_segment)
        axis: Option<String>,
        /// Индекс фигуры в эскизе для оси (если axis="segment")
        axis_shape: Option<usize>,
        /// Индекс сегмента в фигуре для оси (если axis="segment")
        axis_segment: Option<usize>,
        /// Угол вращения в градусах (по умолчанию 360)
        angle: Option<f64>,
        flip: Option<bool>,
        cut: Option<bool>,
        separate: Option<bool>,
        name: Option<String>,
    },
    Boolean {
        op: String,
        target: Option<u64>,
        tool: u64,
        separate: Option<bool>,
        name: Option<String>,
    },
    Helix {
        sketch: u64,
        axis_sketch: Option<u64>,
        axis_shape: Option<usize>,
        axis_segment: Option<usize>,
        mode: Option<String>,
        pitch: f64,
        turns: f64,
        section_diameter: Option<f64>,
        flip: Option<bool>,
        left_hand: Option<bool>,
        cut: Option<bool>,
        separate: Option<bool>,
        name: Option<String>,
    },
    Sweep {
        sketch: u64,
        path_sketch: u64,
        path_shape: Option<usize>,
        frenet: Option<bool>,
        cut: Option<bool>,
        separate: Option<bool>,
        name: Option<String>,
    },
    Cut {
        sketch: u64,
        depth: Option<f64>,
        through_all: Option<bool>,
        flip: Option<bool>,
        both: Option<bool>,
        through_all2: Option<bool>,
        depth2: Option<f64>,
        start_offset: Option<f64>,
        start_vertex: Option<[f64; 3]>,
        regions: Option<Vec<usize>>,
        name: Option<String>,
    },
    Fillet {
        radius: f64,
        edges: Option<Vec<usize>>,
        faces: Option<Vec<usize>>,
        edge_mids: Option<Vec<[f64; 3]>>,
        all: Option<bool>,
    },
    Chamfer {
        distance: Option<f64>,
        size: Option<f64>,
        edges: Option<Vec<usize>>,
        faces: Option<Vec<usize>>,
        edge_mids: Option<Vec<[f64; 3]>>,
        all: Option<bool>,
    },
    SetFeature {
        id: u64,
        name: Option<String>,
        depth: Option<f64>,
        flip: Option<bool>,
        through_all: Option<bool>,
        both: Option<bool>,
        through_all2: Option<bool>,
        depth2: Option<f64>,
        start_offset: Option<f64>,
        start_vertex: Option<[f64; 3]>,
        start_sketch_plane: Option<bool>,
        radius: Option<f64>,
        distance: Option<f64>,
        regions: Option<Vec<usize>>,
        suppressed: Option<bool>,
    },
    DeleteFeature {
        id: u64,
    },
    Faces,
    Edges,
    Color {
        color: Option<ColorSpec>,
        faces: Option<Vec<usize>>,
        glow: Option<f32>,
    },
    Material {
        material: String,
        faces: Option<Vec<usize>>,
    },
    Undo,
    Redo,
    View {
        name: Option<String>,
    },
    Screenshot {
        path: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    },
}

#[cfg(test)]
mod tests {
    use super::ApiCommand;

    #[test]
    fn parses_all_documented_commands() {
        let batch = r##"[
            {"cmd":"new"},
            {"cmd":"add_sketch","plane":"top","offset":5.0},
            {"cmd":"add_sketch","face":2},
            {"cmd":"add_sketch","plane":{"origin":[0,0,10],"normal":[0,0,1]}},
            {"cmd":"sketch_add","sketch":1,"shape":{"type":"rect","x":0,"y":0,"w":20,"h":10}},
            {"cmd":"boss","sketch":1,"depth":10,"regions":[0]},
            {"cmd":"cut","sketch":1,"through_all":true},
            {"cmd":"fillet","radius":2.0,"edges":[0,1]},
            {"cmd":"chamfer","size":1.0,"all":true},
            {"cmd":"color","color":"#ff8800","faces":[0]},
            {"cmd":"color","color":null},
            {"cmd":"material","material":"metal"},
            {"cmd":"import_sldprt","path":"a.sldprt","as_tree":true},
            {"cmd":"rollback","step":3},
            {"cmd":"view","name":"iso"}
        ]"##;
        let parsed: Vec<ApiCommand> = serde_json::from_str(batch).unwrap();
        assert_eq!(parsed.len(), 15);
    }
}
