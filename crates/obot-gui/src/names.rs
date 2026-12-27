//! Labels from a local game archive chosen by the player. The host never
//! supplies paths. Loading runs outside the GUI and API worker threads.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;
use obot_app::Tables;

#[derive(Default)]
struct Labels {
    skills: BTreeMap<i64, (String, u32)>,
    items: BTreeMap<i64, String>,
}

impl Labels {
    fn load(path: &str) -> Result<Self, ()> {
        let tables = Tables::load(path, &[]).map_err(|_| ())?;
        let skills = tables.skill_list();
        let items = tables
            .items
            .iter()
            .map(|item| {
                let name = tables
                    .skill_names
                    .get(&item.name_key)
                    .or_else(|| tables.object_names.get(&item.name_key))
                    .unwrap_or(&item.code_name);
                (i64::from(item.id), name.clone())
            })
            .collect();
        Ok(Self { skills, items })
    }
}

#[derive(Default)]
pub struct Names {
    labels: Labels,
    loading: Option<Receiver<Result<Labels, ()>>>,
    note: String,
}

impl Names {
    pub fn load(&mut self, path: String, ctx: egui::Context) {
        if self.loading.is_some() {
            return;
        }
        self.note = "Loading names…".to_owned();
        let (tx, rx) = mpsc::channel();
        self.loading = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(Labels::load(&path));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) {
        let Some(rx) = &self.loading else { return };
        match rx.try_recv() {
            Ok(Ok(labels)) => {
                self.note = format!(
                    "{} skills, {} items",
                    labels.skills.len(),
                    labels.items.len()
                );
                self.labels = labels;
            }
            Err(TryRecvError::Empty) => return,
            _ => self.note = "Cannot read Media.pk2".to_owned(),
        }
        self.loading = None;
    }

    pub fn note(&self) -> &str {
        &self.note
    }

    pub fn skill(&self, id: i64) -> String {
        self.labels.skills.get(&id).map_or_else(
            || format!("Skill {id}"),
            |(name, level)| format!("{name} Lv. {level} ({id})"),
        )
    }

    pub fn item(&self, id: i64) -> String {
        self.labels
            .items
            .get(&id)
            .map_or_else(|| id.to_string(), |name| format!("{name} ({id})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_distinguish_skill_levels_and_keep_unknown_ids() {
        let mut names = Names::default();
        names.labels.skills.insert(7, ("Wind".to_owned(), 3));
        names.labels.items.insert(7, "Flask".to_owned());
        assert_eq!(names.skill(7), "Wind Lv. 3 (7)");
        assert_eq!(names.item(7), "Flask (7)");
        assert_eq!(names.skill(9), "Skill 9");
        assert_eq!(names.item(9), "9");
    }
}
