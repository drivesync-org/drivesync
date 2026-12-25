use super::super::deletions::{Reviews, INTERFACE};
use super::super::transfers;
use super::*;
use drivesync_engine::{Account, DeletionRequest, DeletionTarget};
use serde_json::json;

fn account(id: &str) -> Account {
    serde_json::from_value(json!({
        "id": id, "provider": "google", "provider_user_id": id, "email": format!("{id}@example.invalid"),
        "display_name": null, "state": "Connected", "created_at": { "unix_millis": 0 }, "updated_at": { "unix_millis": 0 },
    }))
    .unwrap()
}

fn request(id: &str, target: DeletionTarget) -> DeletionRequest {
    DeletionRequest {
        id: id.into(),
        path: format!("folder/{id}.txt").into(),
        target,
        display_name: format!("{id}.txt"),
        is_directory: false,
    }
}

fn published(reviews: &Reviews) -> Vec<HashMap<String, glib::Variant>> {
    reviews.to_variant().get().unwrap()
}

fn ids(reviews: &Reviews) -> Vec<String> {
    published(reviews)
        .iter()
        .map(|review| review["id"].get().unwrap())
        .collect()
}

#[test]
fn an_answer_covers_exactly_the_listed_items() {
    use DeletionTarget::{Computer, Remote};
    let mut reviews = Reviews::default();
    let first = || {
        vec![
            request("a", Remote),
            request("b", Computer),
            request("c", Remote),
        ]
    };
    assert!(reviews.update(vec![(account("one"), first())]));
    let [computer, remote] = &ids(&reviews)[..] else {
        panic!("one review for each destination");
    };
    let covered = |reviews: &Reviews, id: &str| reviews.covered(id).map(|(_, items)| items);
    assert_eq!(covered(&reviews, computer), Some(vec!["b".into()]));
    assert_eq!(
        covered(&reviews, remote),
        Some(vec!["a".into(), "c".into()])
    );
    assert!(!reviews.update(vec![(account("one"), first())]));

    // One more item makes a new review; the answer to the old one covers nothing.
    let mut more = first();
    more.push(request("d", Remote));
    assert!(reviews.update(vec![(account("one"), more)]));
    assert_eq!(&ids(&reviews)[0], computer);
    assert_eq!(covered(&reviews, remote), None);
    assert!(reviews.update(vec![]));
    assert!(ids(&reviews).is_empty());
    assert_eq!(covered(&reviews, computer), None);
}

#[test]
fn names_are_published_only_while_details_are_shared() {
    let mut reviews = Reviews::default();
    assert_eq!(reviews.to_variant().type_().as_str(), "aa{sv}");
    assert!(!reviews.share_details(true), "nothing to publish yet");
    let items: Vec<_> = (0..30)
        .map(|index| request(&index.to_string(), DeletionTarget::Remote))
        .collect();
    reviews.update(vec![(account("one"), items)]);
    let review = &published(&reviews)[0];
    assert_eq!(review["count"].get::<u32>(), Some(30));
    assert_eq!(review["target"].get::<String>().as_deref(), Some("remote"));
    let names = review["items"].get::<Vec<(String, bool)>>().unwrap();
    assert_eq!((names.len(), names[0].0.as_str()), (20, "0.txt"));
    assert_eq!(
        review["account_name"].get::<String>().as_deref(),
        Some("one@example.invalid")
    );
    assert!(reviews.share_details(false));
    let review = &published(&reviews)[0];
    assert!(!review.contains_key("items") && !review.contains_key("account_name"));
    assert_eq!(review["count"].get::<u32>(), Some(30));
}

#[test]
#[ignore = "requires an isolated session bus"]
fn a_surface_is_forgotten_when_it_withdraws_or_leaves_the_bus() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().unwrap();
    let shared = shared_with(
        view_with_accounts(1, &[], Summary::NotStarted, Convergence::Pending),
        BTreeMap::new(),
        true,
    );
    let service = context
        .block_on(dbus::DbusService::connect_with(
            shared.store.handle(),
            shared.roots.clone(),
            shared.transfers.clone(),
            shared.deletions.clone(),
            "com.rtosta.DriveSync.Test.Surfaces.Desktop".into(),
            || {},
        ))
        .unwrap();
    let name = service.unique_name().unwrap();
    let call = |client: &gio::DBusConnection, interface: &str, method: &str, parameters| {
        context
            .block_on(client.call_future(
                Some(&name),
                contract_impl::OBJECT_PATH,
                interface,
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                2000,
            ))
            .unwrap()
    };
    let deletions = || shared.deletions.borrow().presenters.any();
    let downloads = || shared.transfers.borrow().presenters.any();
    let present = |client: &gio::DBusConnection, interface: &str, active: bool| {
        call(client, interface, "Present", (active,).to_variant());
    };
    let (first, second) = (isolated_connection(&address), isolated_connection(&address));
    assert!(!deletions() && !downloads());
    present(&first, INTERFACE, true);
    present(&first, INTERFACE, true);
    assert!(
        deletions() && !downloads(),
        "each kind is declared by itself"
    );
    present(&first, transfers::INTERFACE, true);
    present(&second, INTERFACE, true);
    present(&first, INTERFACE, false);
    assert!(deletions(), "another surface still shows them");
    context.block_on(second.close_future()).unwrap();
    assert!(pump_until(&context, || !deletions()));
    assert!(downloads());
    context.block_on(first.close_future()).unwrap();
    assert!(pump_until(&context, || !downloads()));

    // An answer to something that is not published changes nothing.
    let third = isolated_connection(&address);
    let reply = call(&third, INTERFACE, "Answer", ("1", true).to_variant());
    assert_eq!(reply.get::<(bool,)>(), Some((false,)));
    drop(service);
    drop(third);
    drain(&context);
    bus.down();
}
