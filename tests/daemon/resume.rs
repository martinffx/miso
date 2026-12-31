//! A daemon killed during a turn: the next one takes the turn up with no Client.

use crate::harness::Home;

#[test]
fn a_hard_killed_daemons_replacement_continues_the_turn_with_no_client() {
    let home = Home::new();
    let old = home.spawn_daemon();
    let mut client = home.client();
    let id = client.open_new(&home);
    client.attach(id);
    client.submit(id, "resume marker");
    home.proxy.wait_for_connections(1);
    client.wait_until_stored(id);

    // Dropping it is a SIGKILL, so it gets to do nothing about its work.
    drop(old);
    drop(client);
    let asked = home.proxy.connections();
    let _new = home.spawn_daemon();

    home.proxy.wait_for_connections(asked + 1);
}
