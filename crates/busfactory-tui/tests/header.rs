//! G2: the header's model label follows the graph, so a switch shows up without a restart.

use busfactory_core::state::value::{as_i64, as_list, get};
use busfactory_core::*;
use busfactory_graph::Graph;
use busfactory_testkit::tui::{render, start};

#[test]
fn the_model_label_follows_set_model() {
    let mut app = App::new(busfactory_graph::mini::MiniGraph::new(), || 0);
    // The header is a `view:` node, so the dashboard's views have to be registered to have one.
    let keys = busfactory_tui::register(&mut app.graph, app.store.clone());
    app.keys.extend(keys);
    start(&mut app, 1, "lead", Role::Lead, "sonnet");
    let text = render(&mut app, (98, 46), 0).text;
    assert!(text.contains("sonnet · lead"), "{text}");

    app.step(Msg::Command(Command::SetModel {
        target: ModelTarget::Lead,
        model: "haiku".into(),
    }))
    .unwrap();
    let assist = app.graph.read_key("model:session:assist").unwrap().clone();
    let id =
        as_i64(get(&as_list(get(&assist, "pending").unwrap())[0], "id").unwrap()).unwrap() as u64;
    app.step(Msg::ModelSwitched {
        id,
        target: ModelTarget::Lead,
        to: Ok(Some((ModelId("haiku".into()), AccountName("acct".into())))),
    })
    .unwrap();

    let text = render(&mut app, (98, 46), 0).text;
    assert!(text.contains("haiku · lead"), "{text}");
    assert!(!text.contains("sonnet · lead"), "{text}");
}
