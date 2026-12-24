use super::{Fallible, GoalDecisions, PAGE};
use crate::{
    session::{
        key,
        question_settlement::{self, DIRTY, KIND},
    },
    skip,
};
use std::ops::Bound;
use ycoding_schema::{LosslessString, session};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart,
    resources::KvTable,
    session::{Document, Event, EventTable, latest_sequence},
    tuple_key,
};

impl GoalDecisions {
    async fn apply_question_settlement(&self, event: &Event) -> Fallible<()> {
        let trigger = self
            .durable(KIND, &event.data)
            .filter(|trigger| {
                event.type_.as_str() == Some(KIND)
                    && trigger.session.as_lossless() == &event.aggregate_id
            })
            .ok_or(Error::Rejected("invalid question settlement"))?;
        let lock_owner = self
            .try_owner_of(&trigger.session)?
            .unwrap_or_else(|| trigger.session.clone());
        let _guard = self.lock(&lock_owner).await;
        let Some(marker) = self
            .0
            .client
            .snapshot()?
            .get::<KvTable>(&key(&question_settlement::pending_key(&trigger.session)))?
        else {
            return Ok(());
        };
        let (_, first) = question_settlement::pending(&marker)?;
        if event.seq < first {
            return Ok(());
        }
        if event.seq != first {
            return Err(Error::Rejected(
                "question settlement replay is out of order",
            ));
        }
        if let Some(answered) = trigger.answered
            && let Some(owner) = self.try_owner_of(&trigger.session)?
        {
            if owner != lock_owner {
                return Err(Error::Rejected("question settlement owner changed"));
            }
            self.resume(&owner, &answered).await?;
        }
        self.ack_question(&trigger.session, event.seq).await
    }

    /// Catch up this Session's goal consumer using its durable earliest unprocessed settlement.
    /// The optional exclusive caller cursor is validated against this Session's journal.
    /// Success returns the newer of that cursor and the latest committed settlement sequence
    /// in the read snapshot. Reusing a cursor never skips outstanding consumer work.
    pub async fn recover_question_settlements(
        &self,
        member: &session::Id,
        after: Option<i64>,
    ) -> Fallible<Option<i64>> {
        let snapshot = self.0.client.snapshot()?;
        let kind = LosslessString::from(KIND);
        let scope = [
            KeyPart::String(member.as_lossless()),
            KeyPart::String(&kind),
        ];
        let prefix = tuple_key(&scope);
        if after.is_some_and(|value| value < 0)
            || after.unwrap_or(-1) > latest_sequence(&snapshot, member.as_lossless())?
        {
            return Err(Error::Rejected("invalid question settlement cursor"));
        }
        let newest = snapshot
            .index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    after: None,
                    order: IndexOrder::Descending,
                    limit: 1,
                },
            )?
            .first()
            .map(|entry| entry.record.seq);
        let checkpoint = after.max(newest);
        let name = question_settlement::pending_key(member);
        let Some(row) = snapshot.get::<KvTable>(&key(&name))? else {
            return Ok(checkpoint);
        };
        drop(snapshot);
        let (_, mut first) = question_settlement::pending(&row)?;
        let high_water = newest.ok_or(Error::Rejected("pending question settlement is missing"))?;
        let upper = tuple_key(&[scope[0], scope[1], KeyPart::I64(high_water)]);
        let mut position = None;
        let lower = tuple_key(&[scope[0], scope[1], KeyPart::I64(first)]);
        loop {
            let page = self.0.client.snapshot()?.index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Included(&lower),
                    upper: Bound::Included(&upper),
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: position.as_ref(),
                    limit: PAGE,
                },
            )?;
            if page.first().is_none_or(|entry| {
                entry.record.seq < first || (position.is_none() && entry.record.seq != first)
            }) {
                return Err(Error::Rejected("pending question settlement is missing"));
            }
            let last = page.last().expect("nonempty settlement page");
            position = Some(last.cursor.clone());
            for entry in &page {
                self.apply_question_settlement(&entry.record).await?;
            }
            if page.len() < PAGE || Some(last.record.seq) == newest {
                return Ok(checkpoint);
            }
            first = last.record.seq + 1;
        }
    }

    // Compare with the earliest outstanding settlement under the writer lock. A
    // concurrently committed settlement must keep the Session on the restart list.
    async fn ack_question(&self, member: &session::Id, through: i64) -> Fallible<()> {
        let member = member.clone();
        self.0
            .client
            .submit(move |tx| {
                let name = key(&question_settlement::pending_key(&member));
                let Some(mut row) = tx.get::<KvTable>(&name)? else {
                    return Ok(());
                };
                let (_, first) = question_settlement::pending(&row)?;
                if first != through {
                    return Ok(());
                }
                let kind = KIND.into();
                let scope = [
                    KeyPart::String(member.as_lossless()),
                    KeyPart::String(&kind),
                ];
                let prefix = tuple_key(&scope);
                let lower = tuple_key(&[scope[0], scope[1], KeyPart::I64(through)]);
                let next = tx.index_range::<EventTable>(
                    "event_aggregate_type_seq_idx",
                    IndexQuery {
                        prefix: Some(&prefix),
                        lower: Bound::Excluded(&lower),
                        upper: Bound::Unbounded,
                        order: IndexOrder::Ascending,
                        after: None,
                        limit: 1,
                    },
                )?;
                if let Some(entry) = next.first() {
                    row.value = Document::new(
                        ycoding_schema::ObjectEncoder::new()
                            .field("sessionID", &member)
                            .field("first", entry.record.seq.to_string().as_str())
                            .finish(),
                    )?;
                    row.time_updated = chrono::Utc::now().timestamp_millis();
                    KvTable::put(tx, &row)
                } else {
                    tx.delete::<KvTable>(&name).map(|_| ())
                }
            })?
            .await
    }

    /// Recover after startup or a feed gap without a Session hint. Only Sessions
    /// with unprocessed native question settlements have a marker in this key range.
    pub async fn recover_pending_question_settlements(&self) -> Fallible<()> {
        let mut previous = key(&DIRTY.into());
        let upper = key(&format!("{DIRTY}g").into()); // keys have lowercase SHA-256 suffixes
        let mut first_error = None;
        loop {
            let page = self.0.client.snapshot()?.scan_each::<KvTable>(
                Bound::Excluded(&previous),
                Bound::Excluded(&upper),
                PAGE,
            )?;
            for (stored, row) in &page {
                previous.clone_from(stored);
                let Ok(row) = row else {
                    skip::report(
                        "goal question settlement",
                        &skip::item(stored),
                        skip::UNREADABLE,
                    );
                    continue;
                };
                let applied = match question_settlement::pending(row) {
                    Ok((member, _)) => self
                        .recover_question_settlements(&member, None)
                        .await
                        .map(|_| ()),
                    Err(error) => Err(error),
                };
                if let Err(error) = applied {
                    first_error.get_or_insert(error);
                }
            }
            if page.len() < PAGE {
                return first_error.map_or(Ok(()), Err);
            }
        }
    }
}
