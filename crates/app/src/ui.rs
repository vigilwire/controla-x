//! The Slint side of the window, built from `ui/app.slint`.

slint::slint! {
    #[edition = "1.19"]
    export {
        AppWindow, BoxData, Builtin, CapData, DotData, EntryData, FirstData, Hand, KeyData, LightData, MarkData, ModeData, Motion, Page, PartData,
        MeterData, RowData, SliderData, SpotData, StickData, SwatchData, TabData, TrailPart,
    } from "../ui/app.slint";
}
