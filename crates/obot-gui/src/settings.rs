//! Local profile editing. Only travel commands go to the running bot.
//! Keep account, bridge and plugin settings out of the widgets and API.

use std::io::Write;
use std::path::Path;

use eframe::egui::{self, Color32, DragValue, Ui};
use obot_api::pb::{self, travel_request::To};
use obot_app::Profile;
use obot_core::place;
use serde_json::{json, Value};
use toml_edit::DocumentMut;

use crate::model::{Link, Model};
use crate::names::Names;
use crate::worker::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Training,
    Attack,
    Monsters,
    Protection,
    Pick,
    Pet,
    Town,
    Party,
    Alerts,
}

impl Section {
    pub const ALL: &'static [(Self, &'static str)] = &[
        (Self::Protection, "Protection"),
        (Self::Training, "Training Area"),
        (Self::Attack, "Attack"),
        (Self::Monsters, "Monsters"),
        (Self::Pet, "Pet"),
        (Self::Pick, "Pick Filter"),
        (Self::Town, "Town"),
        (Self::Party, "Party"),
        (Self::Alerts, "Notifications"),
    ];
}

const SECTIONS: &[&str] = &[
    "hunt", "travel", "loot", "potions", "revive", "buffs", "town", "party", "pets", "alerts",
];

#[derive(Default)]
pub struct Editor {
    path: String,
    original: Option<String>,
    fields: Value,
    saved: Value,
    note: String,
    monster: String,
    paused_hunt: Option<Value>,
    skill: String,
    buff: bool,
    rank: &'static str,
    selected_area: usize,
    pub drawing: bool,
}

fn read(text: &str) -> Result<Value, String> {
    let mut fields = Profile::fields_of(text).map_err(|_| "Invalid TOML in profile.")?;
    fields
        .as_object_mut()
        .ok_or("Expected a profile.")?
        .retain(|key, _| SECTIONS.contains(&key.as_str()));
    Ok(fields)
}

// Edit only changed keys. Preserve the original file's unrelated sections,
// including any plugin commands, and comments on untouched settings.
fn merge(text: &str, old: &Value, new: &Value) -> Result<String, String> {
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| "Invalid TOML in profile.")?;
    let fresh = Profile::text_of(new)?
        .parse::<DocumentMut>()
        .map_err(|_| "Could not encode settings.")?;
    for &section in SECTIONS {
        if old[section] == new[section] {
            continue;
        }
        let Some(next) = fresh.get(section) else {
            doc.remove(section);
            continue;
        };
        let Some(previous) = doc.get_mut(section).and_then(|v| v.as_table_mut()) else {
            doc[section] = next.clone();
            continue;
        };
        let table = next.as_table().ok_or("Expected a settings table.")?;
        previous.retain(|k, _| table.contains_key(k));
        for (key, value) in table.iter() {
            if old[section][key] != new[section][key] {
                previous.insert(key, value.clone());
            }
        }
    }
    let result = doc.to_string();
    let check = if doc.contains_key("server") {
        Profile::parse(&result)
    } else {
        Profile::parse_embedded(&result, "Player", Some("Media.pk2"), Some("Data.pk2"))
    };
    check.map_err(|e| {
        if SECTIONS.iter().any(|name| e.contains(&format!("{name}."))) {
            e
        } else {
            "Invalid profile. Check the enabled sections and game files.".to_owned()
        }
    })?;
    Ok(result)
}

fn save(path: &Path, old: &str, new: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("Invalid path.")?;
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "Cannot create temporary file.")?;
    temp.write_all(new.as_bytes())
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Write failed.")?;
    if std::fs::read_to_string(path).as_deref().ok() != Some(old) {
        return Err("File changed on disk. Reopen it before saving.".to_owned());
    }
    temp.persist(path)
        .map_err(|_| "Cannot replace the profile.")?;
    Ok(())
}

fn point(model: &Model, at: pb::Position) -> Option<(f32, f32)> {
    place::to_game(&model.status.as_ref()?.frame, at.x, at.z)
}

fn travel(to: To, hunt_radius: f32) -> Command {
    Command::Travel(pb::TravelRequest {
        to: Some(to),
        hunt_radius,
    })
}

fn circle(x: f32, y: f32, radius: f32) -> Value {
    json!({"x": x, "y": y, "radius": radius})
}

impl Editor {
    pub fn open_path(&mut self, path: String) {
        if self.original.is_some() {
            self.note = "Close the current profile before opening another.".to_owned();
            return;
        }
        self.path = path;
        self.note = self.open().err().unwrap_or_default();
    }

    fn open(&mut self) -> Result<(), String> {
        let path = Path::new(self.path.trim().trim_matches('"'))
            .canonicalize()
            .map_err(|_| "Profile not found.")?;
        let text = std::fs::read_to_string(&path).map_err(|_| "Cannot read profile.")?;
        let fields = read(&text)?;
        // A profile must validate before any values are displayed.
        merge(&text, &fields, &fields).map_err(|_| "This file is not a valid oBot profile.")?;
        self.path = path.to_str().ok_or("Invalid file name.")?.to_owned();
        self.paused_hunt = None;
        self.original = Some(text);
        self.saved = fields.clone();
        self.fields = fields;
        Ok(())
    }

    fn write(&mut self, commit: bool) -> Result<(), String> {
        let original = self.original.as_ref().ok_or("Open the profile first.")?;
        let next = merge(original, &self.saved, &self.fields)?;
        if commit {
            let fields = read(&next)?;
            save(Path::new(&self.path), original, &next)?;
            self.paused_hunt = None;
            self.original = Some(next);
            self.saved = fields.clone();
            self.fields = fields;
        }
        Ok(())
    }

    pub fn set_point(&mut self, model: &Model, at: pb::Position) -> bool {
        let Some((x, y)) = point(model, at) else {
            return false;
        };
        let radius = self.fields["hunt"]["area"]["radius"]
            .as_f64()
            .unwrap_or(30.0);
        let radius = if self.fields["hunt"]["area"].get("z").is_some() {
            radius as f32 / place::GAME_UNIT
        } else {
            radius as f32
        };
        self.fields["hunt"]["area"] = circle(x, y, radius);
        true
    }

    /// In drawing mode the map edits only this draft, never the live session.
    pub fn add_vertex(&mut self, model: &Model, at: pb::Position) {
        let Some((x, y)) = point(model, at) else {
            return;
        };
        if let Some(row) = self
            .fields
            .get_mut("hunt")
            .and_then(|h| h.get_mut("areas"))
            .and_then(|a| a.get_mut(self.selected_area))
        {
            append_vertex(row, x, y);
        }
    }

    pub fn polygon_bar(&mut self, ui: &mut Ui) -> bool {
        let row = &mut self.fields["hunt"]["areas"][self.selected_area];
        let mut done = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong(row["name"].as_str().unwrap_or("Area"));
            let n = vertex_count(row);
            ui.label(format!("{n} points"));
            if n == obot_core::polygon::MAX_POINTS {
                ui.label("Point limit reached");
            }
            if ui.button("Undo point").clicked() {
                undo_vertex(row);
            }
            if ui.button("Done").clicked() {
                done = true;
            }
            ui.label("Click to add a point. Walking is off while drawing.");
        });
        done
    }

    pub fn circles(&self, model: &Model, painter: &egui::Painter, middle: egui::Pos2, scale: f32) {
        let (Some(status), Some(me)) = (&model.status, model.me()) else {
            return;
        };
        let hunt = &self.fields["hunt"];
        for area in
            std::iter::once(&hunt["area"]).chain(hunt["areas"].as_array().into_iter().flatten())
        {
            let (Some(x), Some(y)) = (area["x"].as_f64(), area["y"].as_f64()) else {
                continue;
            };
            let Some((x, z)) = place::from_game(&status.frame, x as f32, y as f32) else {
                continue;
            };
            let centre = middle + egui::vec2((x - me.x) * scale, (me.z - z) * scale);
            let polygon = area["polygon"]
                .as_array()
                .filter(|_| area["use_polygon"] != false);
            if let Some(vertices) = polygon {
                let points: Vec<_> = vertices
                    .iter()
                    .filter_map(|v| {
                        let (x, z) = place::from_game(
                            &status.frame,
                            v[0].as_f64()? as f32,
                            v[1].as_f64()? as f32,
                        )?;
                        Some(middle + egui::vec2((x - me.x) * scale, (me.z - z) * scale))
                    })
                    .collect();
                for p in &points {
                    painter.circle_filled(*p, 3.0, Color32::LIGHT_BLUE);
                }
                for edge in points.windows(2) {
                    painter.line_segment([edge[0], edge[1]], (1.5, Color32::LIGHT_BLUE));
                }
                if points.len() >= 3 {
                    painter.line_segment(
                        [points[points.len() - 1], points[0]],
                        (1.5, Color32::LIGHT_BLUE),
                    );
                }
            }
            for (key, color) in [
                ("radius", Color32::LIGHT_BLUE),
                ("pick_radius", Color32::GOLD),
            ] {
                if polygon.is_some() && key == "radius" {
                    continue;
                }
                if let Some(r) = area[key].as_f64() {
                    let size = r as f32 * place::GAME_UNIT * scale;
                    if size.is_finite() && size > 0.0 {
                        painter.circle_stroke(centre, size, (1.5, color));
                    }
                }
            }
        }
        if let Some(radius) = self.fields["loot"]["radius"].as_f64() {
            painter.circle_stroke(
                middle,
                radius as f32 * place::GAME_UNIT * scale,
                (1.5, Color32::GOLD),
            );
        }
    }

    fn file_bar(&mut self, ui: &mut Ui) {
        const SAVED: &str = "Saved. Restart the host to load it.";
        if self.original.is_none() {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.path)
                        .desired_width(285.0)
                        .hint_text("Local profile path (.toml)"),
                );
                if ui.button("Open").clicked() {
                    self.note = self.open().err().unwrap_or_default();
                }
            });
            ui.small("Open a profile before editing. Travel orders work without a file.");
        } else {
            ui.label(
                Path::new(&self.path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .as_ref(),
            );
            ui.horizontal_wrapped(|ui| {
                let dirty = self.saved != self.fields;
                if ui.button("Check").clicked() {
                    self.note = self
                        .write(false)
                        .err()
                        .unwrap_or_else(|| "Profile is valid.".to_owned());
                }
                if ui.add_enabled(dirty, egui::Button::new("Save")).clicked() {
                    self.note = self.write(true).err().unwrap_or_else(|| SAVED.to_owned());
                }
                if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                    self.paused_hunt = None;
                    self.fields = self.saved.clone();
                    self.note.clear();
                }
                if ui
                    .add_enabled(!dirty, egui::Button::new("Close profile"))
                    .clicked()
                {
                    *self = Self::default();
                }
                if self.saved != self.fields {
                    ui.strong("Unsaved");
                    if self.note == SAVED {
                        self.note = "Save your changes before restarting the host.".to_owned();
                    }
                }
            });
        }
        if !self.note.is_empty() {
            ui.label(&self.note);
        }
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        section: Section,
        model: &Model,
        names: &Names,
        out: &mut Vec<Command>,
    ) {
        egui::ScrollArea::both()
            .id_salt(("settings", section as u8))
            .show(ui, |ui| {
                self.file_bar(ui);
                ui.separator();
                ui.heading(
                    Section::ALL
                        .iter()
                        .find(|(id, _)| *id == section)
                        .unwrap()
                        .1,
                );
                if self.paused_hunt.is_some()
                    && matches!(section, Section::Training | Section::Attack)
                {
                    ui.label("Hunting is off. Saving removes training areas and attack settings.");
                    if ui.button("Restore hunting settings").clicked() {
                        self.set_hunting(true);
                    }
                    return;
                }
                ui.push_id(section as u8, |ui| match section {
                    Section::Training => self.training(ui, model, out),
                    Section::Monsters => {
                        ui.add_enabled_ui(self.original.is_some(), |ui| self.monsters(ui));
                    }
                    Section::Attack => {
                        ui.add_enabled_ui(self.original.is_some(), |ui| {
                            self.attack(ui, model, names)
                        });
                    }
                    _ => {
                        ui.add_enabled_ui(self.original.is_some(), |ui| {
                            controls(ui, section, &mut self.fields)
                        });
                    }
                });
            });
    }

    fn training(&mut self, ui: &mut Ui, model: &Model, out: &mut Vec<Command>) {
        let online =
            model.link == Link::Connected && model.status.as_ref().is_some_and(|s| s.in_world);
        let here = model
            .me()
            .filter(|&at| online && point(model, at).is_some());
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(here.is_some(), egui::Button::new("Get Position"))
                .clicked()
            {
                if let Some(at) = here {
                    self.set_point(model, at);
                }
            }
            if self.fields["hunt"]["area"].is_null() && ui.button("Set coordinates").clicked() {
                self.fields["hunt"]["area"] = circle(0.0, 0.0, 30.0);
            }
            if ui
                .add_enabled(online, egui::Button::new("Stop travel"))
                .clicked()
            {
                out.push(travel(To::Stop(pb::StopTravel {}), 0.0));
            }
        });
        if self.fields["hunt"]["area"].is_object() {
            let area = &mut self.fields["hunt"]["area"];
            ui.group(|ui| {
                if area["z"].is_number() {
                    ui.label("World coordinates. Get Position switches to minimap units.");
                } else {
                    edit_area(ui, area, online, out);
                }
                if ui.small_button("Clear circle").clicked() {
                    *area = Value::Null;
                }
            });
        }
        ui.horizontal(|ui| {
            ui.strong("Named areas");
            if ui
                .add_enabled(self.original.is_some(), egui::Button::new("Add area"))
                .clicked()
            {
                let mut new = self.fields["hunt"]["area"].clone();
                if !new["y"].is_number() {
                    new = circle(0.0, 0.0, 30.0);
                }
                let areas = list(&mut self.fields["hunt"]["areas"]);
                let mut index = areas.len() + 1;
                while areas.iter().any(|a| {
                    a["name"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&format!("Area {index}")))
                }) {
                    index += 1;
                }
                new["name"] = json!(format!("Area {index}"));
                self.selected_area = areas.len();
                areas.push(new);
            }
        });
        if self.fields["hunt"]["areas"].is_array() {
            let areas = list(&mut self.fields["hunt"]["areas"]);
            self.selected_area = self.selected_area.min(areas.len().saturating_sub(1));
            ui.horizontal_wrapped(|ui| {
                for (i, row) in areas.iter().enumerate() {
                    ui.selectable_value(
                        &mut self.selected_area,
                        i,
                        row["name"].as_str().unwrap_or("Unnamed"),
                    );
                }
            });
            let index = self.selected_area;
            let mut remove = None;
            if let Some(row) = areas.get_mut(index) {
                ui.push_id(index, |ui| {
                    ui.group(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            text(ui, "Name", row, "name", "");
                            if ui
                                .add_enabled(here.is_some(), egui::Button::new("Here"))
                                .clicked()
                            {
                                if let Some((x, y)) = here.and_then(|at| point(model, at)) {
                                    row["x"] = json!(x);
                                    row["y"] = json!(y);
                                }
                            }
                            if ui.small_button("Remove").clicked() {
                                remove = Some(index);
                            }
                        });
                        edit_area(ui, row, online, out);
                        radius_option(ui, row, "pick_radius", "Pick radius from centre");
                        if polygon_editor(ui, row, here.and_then(|at| point(model, at))) {
                            self.drawing = true;
                        }
                        let mut levels = row["levels"].is_array();
                        if ui.checkbox(&mut levels, "Activate by level").changed() {
                            row["levels"] = if levels { json!([1, 10]) } else { Value::Null };
                        }
                        if levels {
                            ui.horizontal(|ui| {
                                integer(ui, "From", &mut row["levels"][0], 1, 1..=u32::MAX);
                                integer(ui, "To", &mut row["levels"][1], 10, 1..=u32::MAX);
                            });
                        }
                    });
                });
            }
            if let Some(index) = remove {
                areas.remove(index);
            }
        }
        ui.add_enabled_ui(self.original.is_some(), |ui| {
            pick_radius(ui, &mut self.fields);
            toggle(
                ui,
                "Use teleports",
                &mut self.fields,
                "travel",
                "teleports",
                true,
            );
            if self.fields["hunt"].is_object() {
                threshold(
                    ui,
                    &mut self.fields["hunt"],
                    "return_after_minutes",
                    "Return after (minutes)",
                    60,
                    u32::MAX,
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.monster).hint_text("Monster name"));
            if ui
                .add_enabled(
                    online && !self.monster.trim().is_empty(),
                    egui::Button::new("Find monster"),
                )
                .clicked()
            {
                out.push(travel(To::Monster(self.monster.trim().to_owned()), 0.0));
            }
        });
        if let Some(status) = &model.status {
            ui.label(&status.travel);
        }
    }
    fn attack(&mut self, ui: &mut Ui, model: &Model, names: &Names) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.buff, false, "Attack skills");
            ui.selectable_value(&mut self.buff, true, "Buffs");
        });
        let section = if self.buff { "buffs" } else { "hunt" };
        if !self.buff {
            ui.horizontal_wrapped(|ui| {
                for (rank, label) in [
                    ("", "General"),
                    ("champion", "Champion"),
                    ("giant", "Giant"),
                    ("unique", "Unique"),
                    ("titan", "Titan"),
                    ("elite", "Elite"),
                ] {
                    ui.selectable_value(&mut self.rank, rank, label);
                }
            });
            ui.small("An empty rank uses General. Buffs apply to all ranks.");
        }
        let mut add = None;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.skill).hint_text("Skill name or ID"));
            if ui
                .add_enabled(!self.skill.trim().is_empty(), egui::Button::new("Add"))
                .clicked()
            {
                let skill = self.skill.trim();
                add = Some(
                    skill
                        .parse::<i64>()
                        .map_or_else(|_| json!(skill), |id| json!(id)),
                );
                self.skill.clear();
            }
        });
        ui.columns(2, |cols| {
            cols[0].strong("Known skills");
            if let Some(status) = &model.status {
                for &id in &status.skills {
                    if cols[0].button(format!("+  {}", names.skill(id))).clicked() {
                        add = Some(json!(id));
                    }
                }
            }
            let right = &mut cols[1];
            right.strong("Priority");
            let mut edit = None;
            if self.fields[section]["skills"].is_array() {
                let skills = list(&mut self.fields[section]["skills"]);
                let indices: Vec<usize> = skills
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| {
                        self.buff || s["rank"].as_str().unwrap_or_default() == self.rank
                    })
                    .map(|(i, _)| i)
                    .collect();
                for (visible, &i) in indices.iter().enumerate() {
                    let skill = &skills[i];
                    right.horizontal_wrapped(|ui| {
                        let label = if self.buff {
                            skill
                        } else {
                            skill.get("name").unwrap_or(&skill["id"])
                        };
                        ui.label(label.as_i64().map_or_else(
                            || label.as_str().unwrap_or_default().to_owned(),
                            |id| names.skill(id),
                        ));
                        if visible > 0 && ui.small_button("Up").clicked() {
                            edit = Some((i, indices[visible - 1]));
                        }
                        if visible + 1 < indices.len() && ui.small_button("Down").clicked() {
                            edit = Some((i, indices[visible + 1]));
                        }
                        if ui.small_button("Remove").clicked() {
                            edit = Some((i, i));
                        }
                    });
                }
                if let Some((i, j)) = edit {
                    if i == j {
                        skills.remove(i);
                    } else {
                        skills.swap(i, j);
                    }
                }
            }
        });
        if let Some(value) = add {
            let mut skill = if self.buff {
                value
            } else if value.is_number() {
                json!({"id":value})
            } else {
                json!({"name":value})
            };
            if !self.buff && !self.rank.is_empty() {
                skill["rank"] = json!(self.rank);
            }
            let skills = list(&mut self.fields[section]["skills"]);
            if !skills.contains(&skill) {
                skills.push(skill);
            }
        }
    }

    fn set_hunting(&mut self, on: bool) {
        if on {
            self.fields["hunt"] = self.paused_hunt.take().unwrap_or_else(|| json!({}));
        } else {
            self.paused_hunt = Some(self.fields["hunt"].take());
        }
    }

    fn monsters(&mut self, ui: &mut Ui) {
        let mut on = self.fields["hunt"].is_object();
        if ui.checkbox(&mut on, "Hunt monsters").changed() {
            self.set_hunting(on);
        }
        if !on && self.paused_hunt.is_some() {
            ui.label("Saving removes training areas and attack settings. Turn hunting back on to restore them before saving.");
        }
        if on {
            ui.small("Enter names separated by commas, or use any for all monsters.");
            let hunt = &mut self.fields["hunt"];
            text(ui, "Targets", hunt, "monsters", "any");
            entries(ui, "Prefer", hunt, "prefer", false);
            entries(ui, "Ignore", hunt, "skip", false);
            ui.separator();
            ui.strong("Target priority");
            ui.small("Skip rules win. Preferred names come first, then ranks, then distance.");
            let ranks = &["normal", "champion", "giant", "unique", "titan", "elite"];
            checks(ui, "Prefer ranks", hunt, "prefer_ranks", ranks);
            checks(ui, "Skip ranks", hunt, "skip_ranks", ranks);
            ui.separator();
            ui.strong("In combat");
            ui.horizontal_wrapped(|ui| {
                toggle(
                    ui,
                    "Fight weaker attackers first",
                    &mut self.fields,
                    "hunt",
                    "lower_first",
                    false,
                );
                toggle(
                    ui,
                    "Leave monsters others fight",
                    &mut self.fields,
                    "hunt",
                    "leave_taken",
                    true,
                );
                toggle(
                    ui,
                    "Use berserk",
                    &mut self.fields,
                    "hunt",
                    "berserk",
                    false,
                );
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                toggle(
                    ui,
                    "Protect party members",
                    &mut self.fields,
                    "hunt",
                    "protect_party",
                    false,
                );
                ui.add_enabled_ui(self.fields["hunt"]["protect_party"] == true, |ui| {
                    text(
                        ui,
                        "Guard only",
                        &mut self.fields["hunt"],
                        "protect_name",
                        "",
                    );
                });
            });
            ui.small("Leave blank to help everyone while hunting. Enter one name to wait for attacks on that member.");
        }
    }
}

fn list(value: &mut Value) -> &mut Vec<Value> {
    if !value.is_array() {
        *value = json!([]);
    }
    value.as_array_mut().unwrap()
}

fn vertex_count(row: &Value) -> usize {
    row["polygon"].as_array().map_or(0, Vec::len)
}

fn append_vertex(row: &mut Value, x: f32, y: f32) {
    if !x.is_finite() || !y.is_finite() || vertex_count(row) >= obot_core::polygon::MAX_POINTS {
        return;
    }
    let points = list(&mut row["polygon"]);
    let p = json!([x, y]);
    if points.last() != Some(&p) {
        points.push(p);
    }
    row["use_polygon"] = json!(true);
}

fn undo_vertex(row: &mut Value) {
    if let Some(points) = row["polygon"].as_array_mut() {
        points.pop();
        if points.is_empty() {
            row["polygon"] = Value::Null;
            row["use_polygon"] = Value::Null;
        }
    }
}

// The in-game editor uses the same space-separated X,Y pairs.
fn polygon_text(row: &Value) -> String {
    row["polygon"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            Some(format!(
                "{},{}",
                v[0].as_f64()? as f32,
                v[1].as_f64()? as f32
            ))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn import_polygon(row: &mut Value, text: &str) -> Result<(), &'static str> {
    const SYNTAX: &str = "Use X,Y pairs separated by spaces.";
    let points = text
        .split_whitespace()
        .take(obot_core::polygon::MAX_POINTS + 1)
        .map(|s| {
            let (x, y) = s.split_once(',').ok_or(SYNTAX)?;
            Ok([
                x.parse::<f32>().map_err(|_| SYNTAX)?,
                y.parse::<f32>().map_err(|_| SYNTAX)?,
            ])
        })
        .collect::<Result<Vec<_>, &str>>()?;
    obot_core::polygon::validate(&points)?;
    row["polygon"] = json!(points);
    row["use_polygon"] = json!(true);
    Ok(())
}

fn polygon_editor(ui: &mut Ui, row: &mut Value, here: Option<(f32, f32)>) -> bool {
    let mut draw = false;
    let count = vertex_count(row);
    ui.horizontal_wrapped(|ui| {
        let mut enabled = count > 0 && row["use_polygon"] != false;
        if ui
            .add_enabled(count > 0, egui::Checkbox::new(&mut enabled, "Use polygon"))
            .changed()
        {
            row["use_polygon"] = json!(enabled);
        }
        if ui
            .add_enabled(here.is_some(), egui::Button::new("Draw on map"))
            .clicked()
        {
            draw = true;
        }
        if ui
            .add_enabled(here.is_some(), egui::Button::new("Add here"))
            .clicked()
        {
            if let Some((x, y)) = here {
                append_vertex(row, x, y);
            }
        }
        if count > 0 && ui.button("Undo point").clicked() {
            undo_vertex(row);
        }
    });
    egui::CollapsingHeader::new(format!("Boundary points ({})", vertex_count(row)))
        .id_salt("vertices")
        .show(ui, |ui| {
            ui.label("Use minimap X,Y pairs in order. The last point connects to the first.");
            let input_id = ui.make_persistent_id("paste_boundary");
            let (mut input, mut message) =
                ui.data_mut(|d| d.get_temp::<(String, String)>(input_id).unwrap_or_default());
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(count > 0, egui::Button::new("Copy points"))
                    .clicked()
                {
                    ui.ctx().copy_text(polygon_text(row));
                }
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut input)
                            .hint_text("1,2 3,4 5,1")
                            .desired_width(175.0),
                    )
                    .changed()
                {
                    message.clear();
                }
                if ui
                    .add_enabled(!input.trim().is_empty(), egui::Button::new("Set points"))
                    .clicked()
                {
                    match import_polygon(row, &input) {
                        Ok(()) => {
                            input.clear();
                            message.clear();
                        }
                        Err(why) => message = why.to_owned(),
                    }
                }
            });
            if !message.is_empty() {
                ui.colored_label(Color32::GOLD, &message);
            }
            ui.data_mut(|d| d.insert_temp(input_id, (input, message)));
            if vertex_count(row) > 0 && ui.small_button("Clear points").clicked() {
                row["polygon"] = Value::Null;
                row["use_polygon"] = Value::Null;
            }
            if let Some(vertices) = row["polygon"].as_array_mut() {
                for (index, p) in vertices.iter_mut().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}.", index + 1));
                            for (j, label) in ["X ", "Y "].iter().enumerate() {
                                let mut n = p[j].as_f64().unwrap_or_default();
                                if ui
                                    .add(DragValue::new(&mut n).speed(0.1).prefix(*label))
                                    .changed()
                                {
                                    p[j] = json!(n);
                                }
                            }
                        });
                    });
                }
            }
            if ui.button("Add coordinates").clicked() {
                let x = row["x"].as_f64().unwrap_or_default() as f32;
                let y = row["y"].as_f64().unwrap_or_default() as f32;
                append_vertex(row, x, y);
            }
        });
    draw
}

fn edit_area(ui: &mut Ui, row: &mut Value, online: bool, out: &mut Vec<Command>) {
    ui.horizontal_wrapped(|ui| {
        for (key, title) in [("x", "X"), ("y", "Y"), ("radius", "Radius")] {
            let mut n = row[key].as_f64().unwrap_or_default();
            if ui
                .add(
                    DragValue::new(&mut n)
                        .speed(0.1)
                        .prefix(format!("{title} ")),
                )
                .changed()
            {
                row[key] = json!(n);
            }
        }
        let target = To::Place(pb::MapPoint {
            x: row["x"].as_f64().unwrap_or_default() as f32,
            y: row["y"].as_f64().unwrap_or_default() as f32,
        });
        let radius = row["radius"].as_f64().unwrap_or_default() as f32;
        if ui.add_enabled(online, egui::Button::new("Walk")).clicked() {
            out.push(travel(target.clone(), 0.0));
        }
        if let Some(name) = row.get("name") {
            let name = name.as_str().unwrap_or_default().trim();
            if ui.add_enabled(online && !name.is_empty(),egui::Button::new("Use host area"))
                .on_hover_text("Hunt in the area with this name in the running host's profile. Local edits require a restart.")
                .clicked() {
                out.push(travel(To::Area(name.to_owned()),0.0));
            }
        } else if ui
            .add_enabled(
                online && radius > 0.0 && radius.is_finite(),
                egui::Button::new("Hunt here"),
            )
            .clicked()
        {
            out.push(travel(target, radius));
        }
    });
}

fn enabled(ui: &mut Ui, fields: &mut Value, section: &str, title: &str) -> bool {
    let mut on = fields[section].is_object();
    if ui.checkbox(&mut on, title).changed() {
        fields[section] = if on { json!({}) } else { Value::Null };
    }
    on
}

fn toggle(ui: &mut Ui, title: &str, fields: &mut Value, section: &str, key: &str, default: bool) {
    let mut checked = fields[section][key].as_bool().unwrap_or(default);
    if ui.checkbox(&mut checked, title).changed() {
        fields[section][key] = json!(checked);
    }
}

fn text(ui: &mut Ui, title: &str, row: &mut Value, key: &str, default: &str) {
    ui.horizontal(|ui| {
        ui.label(title);
        let mut s = row[key].as_str().unwrap_or(default).to_owned();
        if ui.text_edit_singleline(&mut s).changed() {
            row[key] = if s.is_empty() { Value::Null } else { json!(s) };
        }
    });
}

fn integer(
    ui: &mut Ui,
    title: &str,
    value: &mut Value,
    default: u32,
    range: std::ops::RangeInclusive<u32>,
) {
    let mut n = value.as_u64().unwrap_or(u64::from(default)) as u32;
    if ui
        .add(
            DragValue::new(&mut n)
                .range(range)
                .prefix(format!("{title} ")),
        )
        .changed()
    {
        *value = json!(n);
    }
}

fn threshold(ui: &mut Ui, row: &mut Value, key: &str, label: &str, default: u32, max: u32) {
    ui.horizontal(|ui| {
        let mut on = row[key].is_number();
        if ui.checkbox(&mut on, label).changed() {
            row[key] = if on { json!(default) } else { Value::Null };
        }
        if on {
            integer(ui, "", &mut row[key], default, 1..=max);
        }
    });
}

fn pick_radius(ui: &mut Ui, fields: &mut Value) {
    if fields["loot"].is_object() {
        radius_option(
            ui,
            &mut fields["loot"],
            "radius",
            "Pick radius from character",
        );
    } else {
        ui.small("Enable pickup in Pick Filter to set a personal limit.");
    }
    ui.small("The game's own pet pickup runs separately.");
}

fn radius_option(ui: &mut Ui, row: &mut Value, key: &str, title: &str) {
    ui.horizontal(|ui| {
        let mut on = row[key].is_number();
        if ui.checkbox(&mut on, title).changed() {
            row[key] = if on { json!(15) } else { Value::Null };
        }
        if on {
            let mut radius = row[key].as_f64().unwrap_or(15.0);
            if ui
                .add(
                    DragValue::new(&mut radius)
                        .speed(0.1)
                        .range(0.001..=f64::from(f32::MAX / place::GAME_UNIT))
                        .suffix(" minimap units"),
                )
                .changed()
            {
                row[key] = json!(radius);
            }
        }
    });
}

fn entries(ui: &mut Ui, title: &str, row: &mut Value, key: &str, ids: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.label(title);
        let id = ui.make_persistent_id(key);
        let mut input = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
        ui.add(egui::TextEdit::singleline(&mut input).desired_width(120.0));
        let value = if ids {
            input
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|v| *v > 0)
                .map(|n| json!(n))
        } else {
            (!input.trim().is_empty()).then(|| json!(input.trim()))
        };
        if ui
            .add_enabled(value.is_some(), egui::Button::new("Add"))
            .clicked()
        {
            let value = value.unwrap();
            let items = list(&mut row[key]);
            if !items.contains(&value) {
                items.push(value);
            }
            input.clear();
        }
        ui.data_mut(|d| d.insert_temp(id, input));
        if row[key].is_array() {
            list(&mut row[key]).retain(|v| {
                let label = v.as_str().map_or_else(|| v.to_string(), String::from);
                !ui.small_button(format!("{label} ×")).clicked()
            });
        }
    });
}

fn checks(ui: &mut Ui, title: &str, row: &mut Value, key: &str, choices: &[&str]) {
    ui.horizontal_wrapped(|ui| {
        ui.label(title);
        for &name in choices {
            let mut on = row[key]
                .as_array()
                .is_some_and(|values| values.iter().any(|v| v == name));
            if ui.checkbox(&mut on, name.replace('_', " ")).changed() {
                let values = list(&mut row[key]);
                if on {
                    values.push(json!(name));
                } else {
                    values.retain(|v| v != name);
                }
            }
        }
    });
}

fn controls(ui: &mut Ui, section: Section, f: &mut Value) {
    match section {
        Section::Protection => {
            if enabled(ui, f, "potions", "Use potions and pills") {
                for (key, label, default) in [
                    ("health_below", "HP below %", 60),
                    ("mana_below", "MP below %", 30),
                    ("vigor_health_below", "Vigor HP below %", 40),
                    ("vigor_mana_below", "Vigor MP below %", 20),
                    ("pet_health_below", "Pet HP below %", 50),
                    ("pet_hunger_below", "Feed pet below %", 30),
                ] {
                    threshold(ui, &mut f["potions"], key, label, default, 100);
                }
                for (key, label) in [
                    ("universal_pill", "Universal pill"),
                    ("purification_pill", "Purification pill"),
                    ("pet_revival", "Revive pet"),
                ] {
                    toggle(ui, label, f, "potions", key, false);
                }
            }
            ui.separator();
            if enabled(ui, f, "revive", "Auto resurrect") {
                toggle(ui, "Use a scroll", f, "revive", "scroll", false);
                toggle(
                    ui,
                    "Revive in place",
                    f,
                    "revive",
                    "at_present_point",
                    false,
                );
                threshold(
                    ui,
                    &mut f["revive"],
                    "wait_seconds",
                    "Wait seconds",
                    10,
                    u32::MAX,
                );
            }
        }
        Section::Pet => {
            if enabled(ui, f, "pets", "Use pets") {
                entries(ui, "Summon item IDs", &mut f["pets"], "call", true);
                toggle(ui, "Attack my target", f, "pets", "attack", false);
                toggle(ui, "Fetch drops", f, "pets", "fetch", false);
            }
        }
        Section::Pick => {
            if enabled(ui, f, "loot", "Pick up drops") {
                pick_radius(ui, f);
                toggle(ui, "Gold only", f, "loot", "gold_only", false);
                toggle(
                    ui,
                    "Keep seal items regardless of category and degree",
                    f,
                    "loot",
                    "seals",
                    true,
                );
                let mut pet = f["loot"]["by"] == "pet";
                if ui.checkbox(&mut pet, "Pet only while summoned").changed() {
                    f["loot"]["by"] = json!(if pet { "pet" } else { "both" });
                }
                let loot = &mut f["loot"];
                threshold(ui, loot, "degree_at_least", "Minimum degree", 1, 30);
                entries(ui, "Skip item IDs", loot, "skip", true);
                checks(
                    ui,
                    "Skip categories",
                    loot,
                    "leave",
                    &["equipment", "potions", "return_scrolls", "other"],
                );
            }
        }
        Section::Party => {
            if enabled(ui, f, "party", "Party rules") {
                ui.horizontal(|ui| {
                    ui.label("Accept invites");
                    for name in ["nobody", "friends", "everybody"] {
                        if ui
                            .radio(
                                f["party"]["accept"].as_str().unwrap_or("nobody") == name,
                                name,
                            )
                            .clicked()
                        {
                            f["party"]["accept"] = json!(name);
                        }
                    }
                });
                entries(ui, "Friends", &mut f["party"], "friends", false);
                entries(ui, "Invite", &mut f["party"], "invite", false);
                toggle(ui, "Share EXP", f, "party", "exp_share", false);
                toggle(ui, "Share items", f, "party", "item_share", false);
                toggle(ui, "Anyone may invite", f, "party", "anyone_invites", false);
            }
        }
        Section::Town => {
            if enabled(ui, f, "town", "Return to town") {
                toggle(ui, "Repair on each visit", f, "town", "repair", false);
                let town = &mut f["town"];
                text(ui, "NPC", town, "npc", "");
                threshold(ui, town, "max_stacks", "Bag stacks", 30, u32::MAX);
                threshold(ui, town, "worn_below", "Durability below %", 10, 100);
                entries(ui, "Sell item IDs", town, "sell", true);
                if ui.button("Add stock rule").clicked() {
                    list(&mut town["stock"]).push(json!({"item":1,"at_least":5,"up_to":50}));
                }
                if town["stock"].is_array() {
                    list(&mut town["stock"]).retain_mut(|rule| {
                        ui.horizontal_wrapped(|ui| {
                            integer(ui, "Item", &mut rule["item"], 1, 1..=u32::MAX);
                            integer(ui, "Below", &mut rule["at_least"], 5, 0..=u32::MAX);
                            integer(ui, "Buy to", &mut rule["up_to"], 50, 1..=u32::MAX);
                            !ui.small_button("Remove").clicked()
                        })
                        .inner
                    });
                }
            }
        }
        Section::Alerts if enabled(ui, f, "alerts", "Customize alerts") => {
            checks(
                ui,
                "Mute",
                &mut f["alerts"],
                "off",
                &["died", "whisper", "game_master", "unique", "disconnected"],
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_hunting_preserves_the_current_area_and_attack_draft() {
        let draft = json!({"areas":[{"name":"Camp"}],"skills":[{"id":12}],"lower_first":true});
        let mut editor = Editor {
            fields: json!({"hunt":draft,"loot":{"radius":8}}),
            ..Editor::default()
        };
        editor.set_hunting(false);
        assert!(editor.fields["hunt"].is_null());
        editor.set_hunting(true);
        assert_eq!(editor.fields["hunt"], draft);
        assert_eq!(editor.fields["loot"]["radius"], 8);
    }

    #[test]
    fn changing_one_setting_preserves_unrelated_tables_and_comments() {
        let source =
            "# player\n[server]\nuser = 'A'\ncharacter = 'B'\n[loot]\nskip = [13] # keep\n";
        let saved = read(source).unwrap();
        assert!(saved.get("server").is_none());
        let mut edited = saved.clone();
        edited["loot"]["radius"] = json!(8.5);
        edited["hunt"]["area"] = circle(2.0, 4.0, 10.0);
        edited["hunt"]["prefer_ranks"] = json!(["normal", "unique"]);
        edited["hunt"]["lower_first"] = json!(true);
        edited["hunt"]["protect_party"] = json!(true);
        edited["hunt"]["protect_name"] = json!("Trail");
        edited["hunt"]["skills"] = json!([{"id": 10}, {"id": 4, "rank": "giant"}]);
        let text = merge(source, &saved, &edited).unwrap();
        assert!(text.contains("# player\n[server]\nuser = 'A'"));
        assert!(text.contains("skip = [13] # keep"));
        let profile = Profile::parse(&text).unwrap();
        assert_eq!(profile.loot.unwrap().radius, Some(8.5));
        let hunt = profile.hunt.unwrap();
        assert!(hunt.lower_first && hunt.protect_party);
        assert_eq!(hunt.protect_name.as_deref(), Some("Trail"));
        assert_eq!(hunt.prefer_ranks, ["normal", "unique"]);
        let skills = hunt.skills;
        assert_eq!(skills[0].id, Some(10));
        assert_eq!(skills[1].rank.as_deref(), Some("giant"));
        edited["loot"]["radius"] = json!(-5);
        assert!(merge(source, &saved, &edited).is_err());
    }

    #[test]
    fn dropping_a_second_profile_preserves_unsaved_work() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.toml");
        let other = dir.path().join("other.toml");
        std::fs::write(&first, "[loot]\nradius=5\n").unwrap();
        std::fs::write(&other, "[loot]\nradius=7\n").unwrap();
        let mut editor = Editor::default();
        editor.open_path(first.to_string_lossy().into_owned());
        assert_eq!(Path::new(&editor.path), first.canonicalize().unwrap());
        editor.fields["loot"]["radius"] = json!(9);
        editor.open_path(other.to_string_lossy().into_owned());
        assert_eq!(editor.fields["loot"]["radius"], 9);
        assert!(editor.note.contains("Close"));
        editor.write(true).unwrap();
        let saved = read(&std::fs::read_to_string(first).unwrap()).unwrap();
        assert_eq!(saved["loot"]["radius"], 9);
        assert_eq!(
            std::fs::read_to_string(other).unwrap(),
            "[loot]\nradius=7\n"
        );
    }

    #[test]
    fn boundary_text_round_trips_and_invalid_paste_leaves_the_draft_alone() {
        let mut row = circle(11., 12., 30.);
        let points = "1,2 -3.5,4 5,1";
        import_polygon(&mut row, points).unwrap();
        assert_eq!(polygon_text(&row), points);
        let old = row.clone();
        for bad in ["1,2 3,4", "1,2 3,4 NaN,2", "1, 2", "0,0 1,1 0,1 1,0"] {
            assert!(import_polygon(&mut row, bad).is_err());
            assert_eq!(row, old);
        }
        undo_vertex(&mut row);
        assert_eq!(vertex_count(&row), 2);
        append_vertex(&mut row, 5., 1.);
        assert_eq!(polygon_text(&row), points);
        for _ in 0..3 {
            undo_vertex(&mut row);
        }
        assert!(row["polygon"].is_null());
        assert!(row["use_polygon"].is_null());
        assert_eq!(row["radius"], json!(30.0));
    }

    #[test]
    fn named_area_pick_limits_round_trip_independently() {
        let source =
            "[hunt]\n[[hunt.areas]]\nname='Camp'\nx=1\ny=-3\nradius=10\n[loot]\nradius=4\n";
        let saved = read(source).unwrap();
        let mut edited = saved.clone();
        edited["hunt"]["areas"][0]["pick_radius"] = json!(2.5);
        let text = merge(source, &saved, &edited).unwrap();
        let actual = read(&text).unwrap();
        assert_eq!(actual["loot"]["radius"], 4);
        assert_eq!(actual["hunt"]["areas"][0]["pick_radius"], 2.5);
        edited["hunt"]["areas"][0]["pick_radius"] = json!(0);
        assert!(merge(source, &saved, &edited).is_err());
        edited["hunt"]["areas"][0]["pick_radius"] = Value::Null;
        assert!(!merge(&text, &actual, &edited)
            .unwrap()
            .contains("pick_radius"));
    }

    #[test]
    fn embedded_edits_do_not_overwrite_newer_files() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.into_temp_path();
        let original = "[hunt]\nmonsters = 'any'\n[loot]\nradius = 8\n";
        std::fs::write(&path, original).unwrap();
        let mut editor = Editor {
            path: path.to_string_lossy().into_owned(),
            ..Editor::default()
        };
        editor.open().unwrap();
        editor.fields["loot"]["radius"] = Value::Null;
        editor.write(true).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("radius"));
        std::fs::write(&path, original).unwrap();
        editor.fields["loot"]["gold_only"] = json!(true);
        assert!(editor.write(true).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
}
