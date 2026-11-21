// SPDX-License-Identifier: GPL-3.0-or-later
use super::{children, encode, number, path_node, read_load_values, value, HOURS};
use crate::Result;
use roxmltree::Node;
use solarcraft_model::{plant::{ConsumerLoad, LoadProfile}, Project};
use solarcraft_store::sha256_hex;
use std::collections::HashSet;

/// IDs belong to individual consumption definitions in the first grid-connected group.
pub(super) fn profiles<'a, 'input>(root: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    path_node(root, &["Verbrauch", "VerbrauchGruppen"]).into_iter()
        .flat_map(|group| children(group, "Verbrauchsdefinition"))
        .flat_map(|definition| definition.children())
        .filter(|node| node.is_element() && !node.has_tag_name("Ueberschussverbrauch"))
        .collect()
}

pub(super) fn id<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    value(node, &["Id"]).or_else(|| value(node, &["ID"]))
        .filter(|id| !id.is_empty() && id.len() <= 80
            && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
}

pub(super) fn split(project: &mut Project, root: Node<'_, '_>, warnings: &mut Vec<String>) -> Result<Vec<Vec<u8>>> {
    let nodes = profiles(root);
    if nodes.len() < 2 { return Ok(vec![]); }
    let unsupported = "Individual load profiles could not be recovered for every grid consumer. The site load uses the available aggregate profile.";
    if nodes.len() > 32 {
        warnings.push(unsupported.into());
        return Ok(vec![]);
    }
    let mut ids = HashSet::new();
    let mut loads = Vec::new();
    let mut blobs = Vec::new();
    for node in nodes {
        let minutes = match node.tag_name().name() {
            "ImportierteProfile" => number::<u32>(node, &["Intervall"]).filter(|&minutes|
                matches!(minutes, 1 | 5 | 15 | 30 | 60) && number::<u32>(node, &["NoOfDays"]) == Some(365)
                    && number::<usize>(node, &["NoOfValues"]) == Some(HOURS * 60 / minutes as usize)),
            "GeneratedConsumption" | "EinzelverbrauchNeu" => Some(60),
            _ => None,
        };
        let Some((minutes, (id, payload))) = minutes.zip(id(node).zip(value(node, &["Values"]))) else {
            warnings.push(unsupported.into());
            return Ok(vec![]);
        };
        if !ids.insert(id.to_ascii_lowercase()) || payload.is_empty() {
            warnings.push(unsupported.into());
            return Ok(vec![]);
        }
        let values = match read_load_values(payload, minutes, HOURS * 60 / minutes as usize) {
            Ok(values) => values,
            Err(error) => {
                warnings.push(format!("{unsupported} {}", error.message));
                return Ok(vec![]);
            }
        };
        let annual_kwh: f64 = values.iter().sum();
        if !(0.0..=1e12).contains(&annual_kwh) {
            warnings.push(unsupported.into());
            return Ok(vec![]);
        }
        let name = ["Name", "Profilname", "Bezeichnung"].iter().find_map(|key| value(node, &[*key]))
            .filter(|name| !name.trim().is_empty() && name.len() <= 200)
            .map_or_else(|| format!("Consumer {}", loads.len() + 1), str::to_owned);
        let bytes = encode(&values)?;
        loads.push(ConsumerLoad {
            id: id.into(), name: name.clone(), annual_kwh,
            profile: LoadProfile::Series {
                blob: sha256_hex(&bytes), name, step_minutes: minutes, values: values.len(), local_year: None,
            },
        });
        blobs.push(bytes);
    }
    warnings.push(format!("Restored {} independently profiled grid consumers with their original intervals.", loads.len()));
    project.consumer_loads = loads;
    Ok(blobs)
}
