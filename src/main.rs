mod adb;
mod backup;
mod control;
mod parser;
mod restore;
mod ui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([980.0, 640.0])
            .with_title("Universal Phone Switch - Android Backup & Restore"),
        ..Default::default()
    };

    eframe::run_native(
        "Universal Phone Switch",
        options,
        Box::new(|cc| Ok(Box::new(ui::App::new(cc)))),
    )
}
