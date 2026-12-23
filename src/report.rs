//! The text for `cargo run -- report`.

use crate::cards::price_text;
use crate::store::{Lead, VisitState};
use crate::tools::{one_line, visit_text};

pub fn report(leads: &[Lead]) -> String {
    if leads.is_empty() {
        return "No leads yet.".to_string();
    }
    leads.iter().map(lead_text).collect::<Vec<_>>().join("\n\n")
}

fn lead_text(lead: &Lead) -> String {
    let wants = &lead.requirements;
    let or_unknown = |value: Option<String>| value.unwrap_or("not given".to_string());

    // The details themselves are only on the dashboard, not in the terminal.
    let contact = match (&lead.contact.name, &lead.contact.phone) {
        (Some(_), Some(_)) => "saved",
        (None, None) => "not given",
        _ => "incomplete",
    };

    let mut lines = vec![
        format!("Lead {}: {}", lead.id, one_line(&lead.name)),
        format!(
            "  Type: {} | Area: {} | BHK: {} | Budget: {}",
            or_unknown(wants.kind.map(|kind| kind.name().to_string())),
            or_unknown(wants.area.as_deref().map(one_line)),
            or_unknown(wants.bhk.map(|n| n.to_string())),
            or_unknown(wants.budget.map(price_text)),
        ),
        format!("  Contact: {contact}"),
        format!("  Visits: {}", lead.visits.len()),
    ];
    for visit in &lead.visits {
        let warning = match visit.problem() {
            None => String::new(),
            Some(status) => format!(" (now {})", status.name()),
        };
        let warning = match visit.state {
            VisitState::Booked => warning,
            state => format!("{warning} ({}, not booked)", state.key()),
        };
        lines.push(format!("    - {}{warning}", visit_text(visit)));
    }

    lines.push(format!("  Alerts: {}", lead.alerts.len()));
    for alert in &lead.alerts {
        lines.push(format!(
            "    - {} | {} | {}",
            alert.created_at.format("%Y-%m-%d %H:%M"),
            alert.reason,
            alert.summary
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::Availability;
    use crate::store::{Alert, Contact, Origin, PropertyList, Requirements, Visit};

    #[test]
    fn shows_leads_visits_and_alerts() {
        let lead = Lead {
            id: 1,
            name: "Test Buyer".to_string(),
            contact: Contact {
                name: Some("Secret Name".to_string()),
                phone: Some("+919800000000".to_string()),
            },
            pending: None,
            answers: vec![],
            created_at: None,
            last_message_at: None,
            origin: Origin::default(),
            sold: false,
            projects: vec![],
            requirements: Requirements {
                kind: None,
                area: Some("Baner".to_string()),
                bhk: Some(2),
                budget: None,
            },
            visits: vec![Visit {
                project_name: "Demo Green Heights".to_string(),
                project_id: 1,
                state: VisitState::Booked,
                unit: "2 BHK Flat".to_string(),
                unit_id: 1,
                status: Availability::SoldOut,
                date: "2026-12-23".parse().unwrap(),
                time: "16:30:00".parse().unwrap(),
                list: PropertyList::Current,
            }],
            alerts: vec![Alert {
                id: 1,
                done_at: None,
                project_id: None,
                reason: "upset".to_string(),
                summary: "Waited too long.".to_string(),
                created_at: "2026-12-22T14:30:00".parse().unwrap(),
            }],
        };

        let expected = "\
Lead 1: Test Buyer
  Type: not given | Area: Baner | BHK: 2 | Budget: not given
  Contact: saved
  Visits: 1
    - Demo Green Heights (2 BHK Flat) on Wednesday, 23 December 2026 at 16:30 (now Sold out)
  Alerts: 1
    - 2026-12-22 14:30 | upset | Waited too long.";
        assert_eq!(report(&[lead]), expected);
        assert_eq!(report(&[]), "No leads yet.");
    }
}
