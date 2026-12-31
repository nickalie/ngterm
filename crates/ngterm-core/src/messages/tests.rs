//! Address and bus regressions ported from upstream's `MessageAddressTests` and `MessageBusTests`.

use super::*;

fn recipient(pane: Uuid) -> MessageRecipient {
    MessageRecipient::new(Uuid::nil(), pane)
}

fn send(bus: &MessageBus, body: &str, panes: &[Uuid]) -> ControlResult {
    bus.send(
        body,
        Some("S:sender"),
        &panes.iter().copied().map(recipient).collect::<Vec<_>>(),
        1.0,
    )
    .unwrap()
}

#[test]
fn recipient_ids_roles_and_case_and_identity_refusals() {
    let pane = Uuid::new_v4();
    assert_eq!(
        MessageAddress::parse(&format!("S:{}", pane.to_string().to_lowercase()), true)
            .unwrap()
            .pane,
        MessagePane::Id(pane)
    );
    for (name, role) in [
        ("left", StatusPane::Left),
        ("primary", StatusPane::Left),
        ("right", StatusPane::Right),
        ("scratch", StatusPane::Scratch),
    ] {
        assert_eq!(
            MessageAddress::parse(&format!("S:{name}"), false).unwrap().pane,
            MessagePane::Role(role)
        );
        assert_eq!(
            MessageAddress::parse(&format!("S:{name}"), true)
                .unwrap_err()
                .to_string(),
            format!("identity \"S:{name}\" must name a pane id, not a role")
        );
    }
    assert_eq!(
        recipient(pane).address,
        format!("{}:{}", uuid_string(Uuid::nil()), uuid_string(pane))
    );
}

#[test]
fn malformed_addresses_name_the_original_input() {
    for text in [
        ":left",
        "S:",
        "S:nope",
        "S:left:extra",
        "",
        "S:00000000000040008000000000000000",
    ] {
        assert_eq!(
            MessageAddress::parse(text, false).unwrap_err().to_string(),
            format!("invalid address \"{text}\": expected SESSION:PANE")
        );
    }
    for identity in [false, true] {
        assert_eq!(
            MessageAddress::parse("S", identity).unwrap_err().to_string(),
            "address \"S\" names a session, not a pane"
        );
    }
}

#[test]
fn oldest_first_metadata_repeat_reads_and_exact_ack() {
    let bus = MessageBus::default();
    let pane = Uuid::new_v4();
    let first = send(&bus, "one", &[pane]).message_id.unwrap();
    send(&bus, "two", &[pane]);
    let read = bus.read(pane, 1, false, &[]);
    assert_eq!(read, bus.read(pane, 1, false, &[]));
    assert_eq!(read.remaining, Some(1));
    assert!(read.acked.is_none());
    let message = &read.messages.unwrap()[0];
    assert_eq!(
        (
            message.id.as_str(),
            message.from.as_deref(),
            message.to.as_str(),
            message.ts,
            message.body.as_str()
        ),
        (
            first.as_str(),
            Some("S:sender"),
            recipient(pane).address.as_str(),
            1.0,
            "one"
        )
    );
    let id = Uuid::parse_str(&first).unwrap();
    assert_eq!(bus.ack(pane, &[id, Uuid::new_v4(), id]), [first]);
    assert!(bus.ack(pane, &[id]).is_empty());
    assert_eq!(bus.read(pane, 32, false, &[]).messages.unwrap()[0].body, "two");
    let taken = bus.read(pane, 1, true, &[]);
    assert_eq!(
        taken.acked.unwrap(),
        taken.messages.unwrap().iter().map(|m| m.id.clone()).collect::<Vec<_>>()
    );
    assert_eq!(bus.pending(pane), 0);
    assert!(bus.read(Uuid::new_v4(), 32, true, &[]).messages.unwrap().is_empty());
}

#[test]
fn bounded_atomic_read_ack_keeps_the_unreturned_remainder() {
    let bus = MessageBus::default();
    let pane = Uuid::new_v4();
    for i in 0..MAX_BATCH + 8 {
        send(&bus, &format!("m{i}"), &[pane]);
    }
    let read = bus.read(pane, 100, false, &[]);
    assert_eq!(read.messages.as_ref().unwrap().len(), MAX_BATCH);
    assert_eq!(read.remaining, Some(8));
    let taken = bus.read(pane, 100, true, &[]);
    assert_eq!(read.messages, taken.messages);
    assert_eq!(taken.remaining, Some(8));
    assert_eq!(
        bus.read(pane, 100, false, &[])
            .messages
            .unwrap()
            .iter()
            .map(|m| m.body.clone())
            .collect::<Vec<_>>(),
        (MAX_BATCH..MAX_BATCH + 8).map(|i| format!("m{i}")).collect::<Vec<_>>()
    );
}

#[test]
fn a_read_leaves_out_the_excepted_messages_before_the_batch_limit() {
    let bus = MessageBus::default();
    let pane = Uuid::new_v4();
    let held: Vec<Uuid> = (0..MAX_BATCH)
        .map(|i| Uuid::parse_str(&send(&bus, &format!("held{i}"), &[pane]).message_id.unwrap()).unwrap())
        .collect();
    let new = send(&bus, "new", &[pane]).message_id.unwrap();
    for ack in [false, true] {
        let read = bus.read(pane, MAX_BATCH, ack, &held);
        let messages = read.messages.unwrap();
        assert_eq!(messages.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), [&new]);
        assert_eq!(read.remaining, Some(MAX_BATCH));
        assert_eq!(read.acked, ack.then(|| vec![new.clone()]));
    }
    let left = bus.read(pane, MAX_BATCH, false, &[]).messages.unwrap();
    assert_eq!(left.len(), MAX_BATCH);
    assert!(left.iter().all(|message| message.body.starts_with("held")));
}

#[test]
fn ack_and_dispose_are_pane_scoped_and_share_one_send_id() {
    let bus = MessageBus::default();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let id = send(&bus, "both", &[a, b]).message_id.unwrap();
    assert_eq!(bus.read(b, 32, false, &[]).messages.unwrap()[0].id, id);
    bus.ack(a, &[Uuid::parse_str(&id).unwrap()]);
    assert_eq!((bus.pending(a), bus.pending(b)), (0, 1));
    send(&bus, "more", &[a, b]);
    bus.dispose(a);
    assert_eq!((bus.pending(a), bus.pending(b)), (0, 2));
    let shared = bus.clone();
    shared.dispose(b);
    assert_eq!(bus.pending(b), 0);
}

#[test]
fn mailbox_count_and_utf8_byte_caps_refuse_only_the_full_recipient() {
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let bus = MessageBus::default();
    for _ in 0..MAX_MESSAGES {
        send(&bus, "x", &[a]);
    }
    let sent = send(&bus, "late", &[a, b]);
    assert_eq!(sent.delivered.unwrap(), [recipient(b).address]);
    assert_eq!(
        sent.rejected.unwrap(),
        [MessageRejection {
            address: recipient(a).address,
            reason: MessageRejectionReason::MailboxFull,
            detail: None,
        }]
    );
    assert_eq!((bus.pending(a), bus.pending(b)), (MAX_MESSAGES, 1));
    bus.dispose(a);
    let chunk = "é".repeat(MAX_BODY_BYTES / 2);
    for _ in 0..MAX_MAILBOX_BYTES / MAX_BODY_BYTES {
        send(&bus, &chunk, &[a]);
    }
    assert_eq!(
        send(&bus, "b", &[a]).rejected.unwrap()[0].reason,
        MessageRejectionReason::MailboxFull
    );
    assert!(bus.send(&(chunk + "é"), None, &[recipient(b)], 1.0).is_err());
    assert_eq!(bus.pending(b), 1);
    assert!(send(&bus, "empty", &[]).delivered.unwrap().is_empty());
}

fn bodies(bus: &MessageBus, pane: Uuid) -> Vec<String> {
    let mail = bus.read(pane, MAX_BATCH, false, &[]).messages.unwrap();
    mail.into_iter().map(|message| message.body).collect()
}

#[test]
fn mail_whose_answers_reached_nobody_goes_back_in_the_old_order() {
    let bus = MessageBus::default();
    let pane = Uuid::new_v4();
    let take = |limit| {
        bus.read(pane, limit, true, &[]);
        bus.take_taken()
    };
    for body in ["0", "1", "2", "3", "4"] {
        send(&bus, body, &[pane]);
    }
    let first = take(2).unwrap();
    assert!(take(1).is_some(), "a reader that got its answer");
    let third = take(1).unwrap();
    send(&bus, "5", &[pane]);
    bus.put_back(third);
    bus.put_back(first);
    assert_eq!(bodies(&bus, pane), ["0", "1", "3", "4", "5"]);
}

#[test]
fn only_a_read_that_removed_mail_has_mail_to_put_back() {
    let bus = MessageBus::default();
    let pane = Uuid::new_v4();
    bus.read(pane, 32, true, &[]);
    assert!(bus.take_taken().is_none(), "an empty mailbox");
    send(&bus, "mail", &[pane]);
    bus.read(pane, 32, false, &[]);
    assert!(bus.take_taken().is_none(), "a read with no ack");
    bus.read(pane, 32, true, &[]);
    assert!(bus.take_taken().is_some());
    assert!(bus.take_taken().is_none(), "it is given one time");
}

#[test]
fn a_full_mailbox_takes_its_mail_back_and_refuses_the_next_send() {
    let bus = MessageBus::default();
    let pane = Uuid::new_v4();
    for n in 0..MAX_MESSAGES {
        send(&bus, &n.to_string(), &[pane]);
    }
    bus.read(pane, MAX_BATCH, true, &[]);
    let taken = bus.take_taken().unwrap();
    for _ in 0..MAX_BATCH {
        assert_eq!(send(&bus, "later", &[pane]).delivered.unwrap().len(), 1);
    }
    bus.put_back(taken);
    assert_eq!(bus.pending(pane), MAX_MESSAGES + MAX_BATCH);
    assert_eq!(bodies(&bus, pane)[0], "0");
    assert_eq!(
        send(&bus, "refused", &[pane]).rejected.unwrap()[0].reason,
        MessageRejectionReason::MailboxFull
    );
}

#[test]
fn mail_of_a_mailbox_that_was_dropped_does_not_come_back() {
    for drop_mailbox in [MessageBus::dispose, MessageBus::drop_mail] {
        for new_mail in [false, true] {
            let bus = MessageBus::default();
            let pane = Uuid::new_v4();
            send(&bus, "for the old program", &[pane]);
            bus.read(pane, 32, true, &[]);
            let taken = bus.take_taken().unwrap();
            drop_mailbox(&bus, pane);
            if new_mail {
                send(&bus, "new", &[pane]);
            }
            bus.put_back(taken);
            assert_eq!(bus.pending(pane), usize::from(new_mail));
        }
    }
}
