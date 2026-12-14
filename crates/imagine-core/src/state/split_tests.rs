use super::*;
use SplitLayout::{GridFour, OnePlusTwo, Single, ThreeColumns, TwoColumns, TwoRows};

fn browser<const N: usize>() -> (BrowserState, [TabId; N]) {
    let mut browser = BrowserState::new_empty_with_id_base(1);
    let tabs = std::array::from_fn(|i| {
        browser.open_url_in_new_tab(&format!("https://example.com/{i}"), 0)
    });
    (browser, tabs)
}

fn order(browser: &BrowserState) -> Vec<TabId> {
    browser.tabs.iter().map(|tab| tab.id).collect()
}

fn check_groups(browser: &BrowserState) {
    let order = order(browser);
    let mut grouped = std::collections::HashSet::new();
    for group in &browser.split_groups {
        assert!(group.layout.is_split());
        assert_eq!(group.panes.len(), group.layout.pane_count());
        assert!(order
            .windows(group.panes.len())
            .any(|window| window == group.panes));
        assert!(group.panes.iter().all(|&tab| grouped.insert(tab)));
        assert!(group.active_pane < group.panes.len());
        if let Some(active) = browser.active_tab.filter(|id| group.panes.contains(id)) {
            assert_eq!(group.panes[group.active_pane], active);
        }
    }
    assert!(browser.active_tab.is_none_or(|id| order.contains(&id)));
}

#[test]
fn edge_drop_grows_the_group_from_one_to_four_panes() {
    let (mut b, [other, a, b1, c, d]) = browser();
    b.activate_tab(a, 0);
    let group = b.split_tab_with_active(b1, a, SplitEdge::Left, 1).unwrap();
    assert_eq!(b.active_split_group().unwrap().layout, TwoColumns);
    assert_eq!(b.visible_tabs(), [b1, a]);
    assert_eq!(
        b.split_tab_with_active(c, a, SplitEdge::Right, 2),
        Some(group)
    );
    assert_eq!(b.active_split_group().unwrap().layout, ThreeColumns);
    assert_eq!(b.visible_tabs(), [b1, a, c]);
    assert_eq!(
        b.split_tab_with_active(d, c, SplitEdge::Bottom, 3),
        Some(group)
    );
    assert_eq!(b.active_split_group().unwrap().layout, GridFour);
    assert_eq!(b.visible_tabs(), [b1, a, c, d]);
    let previous = b.clone();
    assert_eq!(b.split_tab_with_active(other, a, SplitEdge::Left, 4), None);
    assert_eq!(b, previous);
    check_groups(&b);
}

#[test]
fn bottom_drop_stacks_panes_and_can_steal_a_member_of_another_group() {
    let (mut b, [a, b1, c, d]) = browser();
    let source = b.split_tabs_together(&[c, d], Some(TwoRows), 1).unwrap();
    b.activate_tab(a, 2);
    let dest = b
        .split_tab_with_active(b1, a, SplitEdge::Bottom, 3)
        .unwrap();
    assert_eq!(b.active_split_group().unwrap().layout, TwoRows);
    assert_eq!(b.visible_tabs(), [a, b1]);
    assert_eq!(
        b.split_tab_with_active(c, a, SplitEdge::Bottom, 4),
        Some(dest)
    );
    assert_eq!(b.active_split_group().unwrap().layout, OnePlusTwo);
    assert_eq!(b.visible_tabs(), [a, b1, c]);
    assert!(b.split_groups.iter().all(|group| group.id != source));
    assert!(b.split_group_for_tab(d).is_none());
    assert_eq!(b.split_tab_with_active(c, a, SplitEdge::Left, 5), None);
    check_groups(&b);
}

#[test]
fn selection_creates_independent_groups_and_restores_each_group_focus() {
    let (mut b, [a, b1, c, d, e, f, g]) = browser();
    let first = b.split_tabs_together(&[c, a], None, 1).unwrap();
    b.activate_split_pane(a, 2);
    let second = b.split_tabs_together(&[f, d, b1], None, 3).unwrap();
    assert_ne!(first, second);
    assert_eq!(b.active_split_group().unwrap().layout, ThreeColumns);
    assert_eq!(order(&b), [c, a, f, d, b1, e, g]);
    assert_eq!(b.visible_tabs(), [f, d, b1]);
    assert_eq!(b.cycle_active_split_pane(-1, 4), Some(b1));
    assert_eq!(b.activate_prev_tab(5), Some(a));
    assert_eq!(b.visible_tabs(), [c, a]);
    assert_eq!(b.activate_next_tab(6), Some(b1));
    assert_eq!(b.activate_next_tab(7), Some(e));
    assert_eq!(b.visible_tabs(), [e]);
    assert!(!b.activate_split_pane(g, 8));
    check_groups(&b);

    let third = b.split_tabs_together(&[a, d, e, g], None, 9).unwrap();
    assert_eq!(b.active_split_group().unwrap().id, third);
    assert_eq!(b.active_split_group().unwrap().layout, GridFour);
    assert_eq!(b.split_group_for_tab(f).unwrap().panes, [f, b1]);
    assert!(b.split_group_for_tab(c).is_none());
    check_groups(&b);
}

#[test]
fn group_selection_rejects_invalid_tabs_without_changing_state() {
    let (mut b, [a, b1, c]) = browser();
    let initial = b.clone();
    for (tabs, layout) in [
        (vec![a, a], None),
        (vec![a, TabId(99)], None),
        (vec![a], Some(Single)),
        (vec![a, b1, c], Some(GridFour)),
        (vec![a, b1], Some(Single)),
    ] {
        assert_eq!(b.split_tabs_together(&tabs, layout, 1), None);
        assert_eq!(b, initial);
    }
}

#[test]
fn changing_layout_adds_pickers_and_shrinking_keeps_the_focused_pane() {
    let (mut b, [a, page]) = browser();
    b.activate_tab(a, 1);
    b.set_active_split_layout(TwoRows, 2);
    let first_picker = b.active_tab.unwrap();
    let picker = b.tab(first_picker).unwrap();
    assert_eq!(picker.url, InternalPage::SplitPicker.url());
    assert_eq!(picker.title, "Nouveau panneau");
    assert_eq!(picker.engine, EngineKind::Native);
    let id = b.active_split_group().unwrap().id;

    b.set_active_split_layout(GridFour, 3);
    let second_picker = b.active_tab.unwrap();
    let visible = b.visible_tabs();
    assert_eq!(visible[..3], [a, first_picker, second_picker]);
    let third_picker = visible[3];
    assert!(b.replace_split_pane_with_tab(third_picker, page, 4));
    b.set_active_split_layout(TwoColumns, 5);
    assert_eq!(b.visible_tabs(), [a, page]);
    assert_eq!(b.active_tab, Some(page));
    assert_eq!(b.active_split_group().unwrap().id, id);
    assert!(b.tab(first_picker).is_none());
    assert!(b.tab(second_picker).is_none());
    check_groups(&b);

    b.set_active_split_layout(ThreeColumns, 6);
    let picker = b.active_tab.unwrap();
    b.set_active_split_layout(Single, 7);
    assert_eq!(order(&b), [a, page]);
    assert_eq!(b.active_tab, Some(a));
    assert!(b.split_groups.is_empty() && b.tab(picker).is_none());
    assert!(b.closed_tabs.is_empty());
}

#[test]
fn shrinking_detaches_real_tabs_in_the_window_and_preserves_a_focused_picker() {
    let (mut b, [a, b1, c]) = browser();
    b.split_tabs_together(&[a, b1, c], None, 1).unwrap();
    b.set_active_split_layout(GridFour, 2);
    let picker = b.active_tab.unwrap();
    b.set_active_split_layout(TwoColumns, 3);
    assert_eq!(b.visible_tabs(), [a, picker]);
    assert_eq!(order(&b), [a, picker, b1, c]);
    assert_eq!(b.active_tab, Some(picker));
    check_groups(&b);
}

#[test]
fn picker_replacement_removes_it_and_reduces_the_chosen_tabs_old_group() {
    let (mut b, [a, b1, c, d]) = browser();
    b.split_tabs_together(&[b1, c, d], None, 1).unwrap();
    b.activate_tab(a, 2);
    b.set_active_split_layout(TwoColumns, 3);
    let picker = b.active_tab.unwrap();
    assert!(!b.replace_split_pane_with_tab(a, c, 4));
    assert!(!b.replace_split_pane_with_tab(picker, TabId(999), 4));
    assert!(b.replace_split_pane_with_tab(picker, c, 4));
    assert!(b.tab(picker).is_none());
    assert_eq!(b.active_tab, Some(c));
    assert_eq!(b.tab(c).unwrap().last_active_ms, 4);
    assert_eq!(b.visible_tabs(), [a, c]);
    assert_eq!(b.split_group_for_tab(b1).unwrap().panes, [b1, d]);
    assert!(b.closed_tabs.is_empty());
    check_groups(&b);
}

#[test]
fn a_picker_can_be_replaced_with_a_sibling_without_duplicating_it() {
    let (mut b, [a]) = browser();
    b.set_active_split_layout(TwoRows, 1);
    let picker = b.active_tab.unwrap();
    assert!(b.replace_split_pane_with_tab(picker, a, 2));
    assert_eq!(order(&b), [a]);
    assert_eq!(b.active_tab, Some(a));
    assert!(b.active_split_group().is_none());
}

#[test]
fn detaching_a_pane_leaves_it_standalone_and_reduces_the_group() {
    let (mut b, [a, b1, c, d, e]) = browser();
    let group = b.split_tabs_together(&[a, b1, c, d], None, 1).unwrap();
    b.activate_split_pane(b1, 2);
    assert!(b.detach_split_pane(b1, 3));
    assert_eq!(b.active_tab, Some(b1));
    assert_eq!(b.visible_tabs(), [b1]);
    assert_eq!(order(&b), [a, c, d, b1, e]);
    assert_eq!(b.split_group_for_tab(a).unwrap().layout, OnePlusTwo);
    assert_eq!(b.split_group_for_tab(a).unwrap().panes, [a, c, d]);

    assert!(b.detach_split_pane(c, 4));
    assert_eq!(b.split_group_for_tab(a).unwrap().layout, TwoColumns);
    assert_eq!(b.split_group_for_tab(a).unwrap().id, group);
    assert!(b.detach_split_pane(a, 5));
    assert!(!b.detach_split_pane(a, 6));
    assert!(b.split_groups.is_empty());
    assert_eq!(order(&b), [d, a, c, b1, e]);
    assert!(b.closed_tabs.is_empty());
    check_groups(&b);
}

#[test]
fn closing_panels_uses_a_survivor_for_focus_and_records_only_real_pages() {
    let (mut b, [a, b1, outside]) = browser();
    b.split_tabs_together(&[a, b1], None, 1).unwrap();
    b.set_active_split_layout(ThreeColumns, 2);
    let picker = b.active_tab.unwrap();
    assert_eq!(b.close_split_pane(outside, 3), None);
    assert_eq!(b.close_split_pane(picker, 3).unwrap().1, "Nouveau panneau");
    assert_eq!(b.active_tab, Some(b1));
    assert!(b.closed_tabs.is_empty());
    assert_eq!(
        b.close_split_pane(b1, 4).unwrap().0,
        "https://example.com/1"
    );
    assert_eq!(b.active_tab, Some(a));
    assert_eq!(order(&b), [a, outside]);
    assert!(b.split_groups.is_empty());
    assert_eq!(b.closed_tabs.len(), 1);
    check_groups(&b);
}

#[test]
fn existing_close_and_transfer_operations_clean_up_group_membership() {
    let (mut b, [a, b1, c, d, e, f]) = browser();
    b.split_tabs_together(&[a, b1, c, d], None, 1).unwrap();
    b.split_tabs_together(&[e, f], None, 2).unwrap();
    b.toggle_pin(c);
    b.toggle_pin(d);
    assert!(b.close_tab(a, 3));
    assert_eq!(b.split_group_for_tab(b1).unwrap().layout, OnePlusTwo);
    assert_eq!(b.detach_tab(b1, 4).unwrap().id, b1);
    assert_eq!(b.split_group_for_tab(c).unwrap().layout, TwoColumns);
    assert_eq!(b.close_other_tabs(e, 5), [f]);
    assert_eq!(b.split_group_for_tab(e), None);
    assert_eq!(b.split_group_for_tab(c).unwrap().panes, [c, d]);
    check_groups(&b);
}

#[test]
fn reordering_duplication_and_adoption_never_split_a_group() {
    let (mut b, [a, b1, c, d, e]) = browser();
    b.split_tabs_together(&[a, b1], None, 1).unwrap();
    b.split_tabs_together(&[c, d], None, 2).unwrap();
    b.activate_split_pane(a, 3);
    assert!(b.swap_split_pane_next(b1));
    assert_eq!(b.visible_tabs(), [b1, a]);
    assert_eq!(b.active_split_group().unwrap().active_pane, 1);
    assert!(b.move_tab(a, 2));
    assert_eq!(order(&b), [c, d, b1, a, e]);
    assert!(b.move_tab(e, 1));
    assert_eq!(order(&b), [e, c, d, b1, a]);

    let duplicate = b.duplicate_tab(c, 4).unwrap();
    assert_eq!(order(&b), [e, c, d, duplicate, b1, a]);
    let mut source = BrowserState::new_with_defaults(0);
    let id = source.open_url_in_new_tab("https://transfer.example", 0);
    let mut meta = source.detach_tab(id, 1).unwrap();
    meta.id = TabId(1000);
    b.adopt_tab(meta, Some(2), false, 5);
    assert_eq!(order(&b), [e, TabId(1000), c, d, duplicate, b1, a]);
    check_groups(&b);
}

#[test]
fn ratios_equalize_per_group_and_visible_panels_resist_lifecycle_updates() {
    let (mut b, [a, b1, c, background]) = browser();
    let id = b.split_tabs_together(&[a, b1, c], None, 1).unwrap();
    let group = b.active_split_group().unwrap();
    assert_eq!(
        (group.primary_ratio, group.secondary_ratio),
        (1.0 / 3.0, 2.0 / 3.0)
    );
    b.set_split_ratios(id, 0.26, 0.71);
    let group = b.active_split_group().unwrap();
    assert_eq!((group.primary_ratio, group.secondary_ratio), (0.26, 0.71));
    b.set_active_split_layout(ThreeColumns, 2);
    assert_eq!(b.active_split_group().unwrap().primary_ratio, 0.26);
    b.equalize_split_group(id);
    assert_eq!(b.active_split_group().unwrap().secondary_ratio, 2.0 / 3.0);

    assert_eq!(b.active_tab, Some(a));
    assert!(!b.mark_tab_throttled(b1));
    assert!(!b.mark_tab_hibernated(c));
    assert!(b.mark_tab_hibernated(background));
}

#[test]
fn split_operations_date_only_tabs_leaving_visibility() {
    let (mut b, [hidden, a, b1, c]) = browser();
    // `hidden` est caché : sa date ne doit plus être modifiée ensuite.
    b.activate_tab(a, 10);
    b.tab_mut(hidden).unwrap().last_active_ms = 7;
    // Création du groupe : aucun onglet visible ne disparaît, le caché garde sa date.
    b.split_tabs_together(&[a, b1], None, 500).unwrap();
    assert_eq!(b.tab(hidden).unwrap().last_active_ms, 7);
    assert_eq!(b.visible_tabs(), [a, b1]);
    // Activer un onglet hors groupe date les deux panneaux qui quittent le premier plan.
    b.tab_mut(a).unwrap().last_active_ms = 1;
    b.tab_mut(b1).unwrap().last_active_ms = 2;
    b.activate_tab(c, 1_000_000);
    assert_eq!(b.tab(a).unwrap().last_active_ms, 1_000_000);
    assert_eq!(b.tab(b1).unwrap().last_active_ms, 1_000_000);
    assert_eq!(b.tab(hidden).unwrap().last_active_ms, 7);
}

#[test]
fn leaving_a_group_by_opening_a_tab_dates_every_pane() {
    let (mut b, [a, b1, c]) = browser();
    b.split_tabs_together(&[a, b1], None, 5).unwrap();
    b.tab_mut(a).unwrap().last_active_ms = 1;
    b.tab_mut(b1).unwrap().last_active_ms = 2;
    b.tab_mut(c).unwrap().last_active_ms = 3;
    let opened = b.open_url_in_new_tab("https://new.example.com", 900_000);
    assert_eq!(b.tab(a).unwrap().last_active_ms, 900_000);
    assert_eq!(b.tab(b1).unwrap().last_active_ms, 900_000);
    assert_eq!(b.tab(c).unwrap().last_active_ms, 3);
    let copy = b.duplicate_tab(opened, 1_200_000).unwrap();
    assert_eq!(b.tab(opened).unwrap().last_active_ms, 1_200_000);
    assert_eq!(b.tab(copy).unwrap().last_active_ms, 1_200_000);
    assert_eq!(b.tab(a).unwrap().last_active_ms, 900_000);
}

#[test]
fn collapsing_a_group_to_single_dates_the_panes_that_leave() {
    let (mut b, [a, b1]) = browser();
    b.split_tabs_together(&[a, b1], None, 5).unwrap();
    b.activate_tab(a, 5);
    b.tab_mut(b1).unwrap().last_active_ms = 1;
    b.set_active_split_layout(Single, 800_000);
    assert_eq!(b.visible_tabs(), [a]);
    assert_eq!(b.tab(b1).unwrap().last_active_ms, 800_000);
    assert_eq!(b.tab(a).unwrap().last_active_ms, 800_000);
}
