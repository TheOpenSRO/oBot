//! `obot-gui`: the oBot desktop app. A window onto a bot that `obot
//! serve` runs: it speaks only the bot's API, as any other client does.
//!
//! ```text
//! obot-gui [--api ADDR]
//! ```
//!
//! The API's token is read from the `OBOT_API_TOKEN` environment variable
//! when it is set, and typed into the window otherwise. It is never
//! printed, drawn or stored.

// Without this a console window opens beside the app on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod model;
mod ui;
mod worker;

use std::process::ExitCode;

use eframe::egui;
use obot_api::{DEFAULT_LISTEN, TOKEN_VAR};

use model::Model;
use ui::View;
use worker::{Command, Worker};

struct App {
    model: Model,
    view: View,
    worker: Worker,
}

impl App {
    fn take_news(&mut self) {
        while let Ok(update) = self.worker.updates.try_recv() {
            self.model.apply(update);
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.take_news();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        for command in ui::draw(ui, &self.model, &mut self.view) {
            self.worker.ask(command);
        }
    }
}

fn usage() -> String {
    format!(
        "usage: obot-gui [--api ADDR]\n\n  \
         --api   where a bot's API is served (default {DEFAULT_LISTEN})\n\n\
         The API's token is read from the {TOKEN_VAR} environment variable when it is\n\
         set, and typed into the window otherwise."
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut addr = DEFAULT_LISTEN.to_owned();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match (arg.as_str(), it.next()) {
            ("--api", Some(value)) => addr = value.clone(),
            ("--help" | "-h", _) => {
                println!("{}", usage());
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("{}", usage());
                return ExitCode::FAILURE;
            }
        }
    }
    let token = std::env::var(TOKEN_VAR).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("oBot")
            .with_inner_size([1000.0, 700.0])
            .with_min_inner_size([640.0, 420.0]),
        ..eframe::NativeOptions::default()
    };
    let made = eframe::run_native(
        "oBot",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let worker = worker::spawn(move || ctx.request_repaint())?;
            // With a token at hand there is nothing to type: connect.
            if !token.is_empty() {
                worker.ask(Command::Connect {
                    addr: addr.clone(),
                    token: token.clone(),
                });
            }
            Ok(Box::new(App {
                model: Model::default(),
                view: View::new(addr, token),
                worker,
            }))
        }),
    );
    match made {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("obot-gui: the window could not be opened: {e}");
            ExitCode::FAILURE
        }
    }
}
