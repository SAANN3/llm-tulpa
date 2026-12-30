use std::collections::HashMap;

use sea_orm::{
    prelude::*, ActiveValue::{NotSet, Set}, DatabaseTransaction, IsolationLevel, PaginatorTrait,
    QueryOrder, QuerySelect, QueryTrait, TransactionTrait,
};

use super::{Chat, ChatStore, ChatStoreErrors, entities::{chats, message_files, message_images, messages, tool_calls}};
use crate::{
    plugins::events::PluginEvent,
    services::{file_store::FileStore, tool_selection_store::ToolSelectionStore},
};

// Bound both Postgres bind parameters and the amount of message/image data held at once.
const COPY_BATCH: usize = 256;

pub(crate) struct ForkPlan {
    source: chats::Model,
    message_ids: Vec<i64>,
    full: bool,
    pub file_ids: Vec<i64>,
}

impl ChatStore {
    pub(crate) async fn fork_plan(
        &self, user_id: i64, chat_id: i64, at_message_id: Option<i64>,
    ) -> Result<ForkPlan, ChatStoreErrors> {
        let source = chats::Entity::find_by_id(chat_id)
            .filter(chats::Column::UserId.eq(user_id))
            .filter(chats::Column::IsDeleted.eq(false))
            .filter(chats::Column::IsService.eq(false))
            .one(&self.db).await?.ok_or(ChatStoreErrors::NotFound)?;

        let history: Vec<(i64, String)> = messages::Entity::find()
            .select_only()
            .columns([messages::Column::Id, messages::Column::Role])
            .filter(messages::Column::ChatId.eq(chat_id))
            .order_by_asc(messages::Column::Id)
            .into_tuple().all(&self.db).await?;
        let mut end = match at_message_id {
            Some(id) => history.binary_search_by_key(&id, |(mid, _)| *mid)
                .map_err(|_| ChatStoreErrors::NotFound)? + 1,
            None => history.len(),
        };

        // A tool exchange is indivisible. A cut inside it includes every result, or
        // stops before the assistant if the remaining results haven't arrived yet.
        let mut start = end;
        while start > 0 && history[start - 1].1 == "tool" {
            start -= 1;
        }
        if start > 0 && history[start - 1].1 == "assistant" {
            let expected = tool_calls::Entity::find()
                .filter(tool_calls::Column::MessageId.eq(history[start - 1].0))
                .count(&self.db).await?;
            let stored = history[start..].iter().take_while(|(_, role)| role == "tool").count();
            end = if stored < expected as usize { start - 1 } else { start + stored };
        }
        if end == 0 {
            return Err(ChatStoreErrors::Conflict("the chat has no complete message to fork".into()));
        }

        let through = messages::Entity::find()
            .select_only().column(messages::Column::Id)
            .filter(messages::Column::ChatId.eq(chat_id))
            .filter(messages::Column::Id.lte(history[end - 1].0));
        let file_ids = message_files::Entity::find()
            .select_only().column(message_files::Column::FileId).distinct()
            .filter(message_files::Column::MessageId.in_subquery(through.into_query()))
            .into_tuple().all(&self.db).await?;
        let full = end == history.len();
        let message_ids = history.into_iter().take(end).map(|(id, _)| id).collect();
        Ok(ForkPlan { source, message_ids, full, file_ids })
    }

    pub(crate) async fn insert_fork(
        &self, plan: ForkPlan, files: &HashMap<i64, i64>,
    ) -> Result<Chat, ChatStoreErrors> {
        let ForkPlan { source, message_ids, full, .. } = plan;
        let txn = self.db.begin_with_config(Some(IsolationLevel::RepeatableRead), None).await?;
        // Don't combine a stale file plan with edited history. New turns after the cut are fine.
        let current = chats::Entity::find_by_id(source.id).one(&txn).await?;
        if current.as_ref() != Some(&source) {
            return Err(ChatStoreErrors::Conflict("the chat changed while forking, try again".into()));
        }
        // An earlier cut must not reveal later notes or facts. Rebuild summaries from
        // copied history because the original summary references the old message IDs.
        let row = chats::ActiveModel {
            user_id: Set(source.user_id),
            name: Set(format!("{} (fork)", source.name)),
            model_id: Set(source.model_id),
            launch_profile_id: Set(source.launch_profile_id),
            tool_mode: Set(source.tool_mode),
            folder_id: Set(source.folder_id),
            think_level: Set(source.think_level),
            notes: Set(if full { source.notes } else { None }),
            memory_snapshot: Set(if full { source.memory_snapshot } else { None }),
            key_facts: Set(if full { source.key_facts } else { None }),
            agent_policy: Set(source.agent_policy),
            ..Default::default()
        }.insert(&txn).await?;

        for ids in message_ids.chunks(COPY_BATCH) {
            Self::copy_messages(&txn, source.id, row.id, ids, files).await?;
        }
        ToolSelectionStore::copy_to_new_chat(&txn, source.id, row.id).await?;
        let copies: Vec<_> = files.values().copied().collect();
        FileStore::attach_files_in_txn(&txn, &copies, row.id, source.user_id).await?;
        let chat = self.to_chat(row).await?;
        txn.commit().await?;
        self.plugin_events.fire(PluginEvent::ChatCreated { user_id: source.user_id, chat_id: chat.id, state: &chat }).await;
        Ok(chat)
    }

    async fn copy_messages(
        txn: &DatabaseTransaction, source: i64, target: i64, ids: &[i64], files: &HashMap<i64, i64>,
    ) -> Result<(), ChatStoreErrors> {
        let rows = messages::Entity::find()
            .filter(messages::Column::ChatId.eq(source))
            .filter(messages::Column::Id.is_in(ids.iter().copied()))
            .order_by_asc(messages::Column::Id).all(txn).await?;
        if rows.len() != ids.len() {
            return Err(ChatStoreErrors::Conflict("the chat changed while forking, try again".into()));
        }
        let mut keys = messages::Entity::insert_many(rows.into_iter().map(|row| messages::ActiveModel {
            id: NotSet,
            chat_id: Set(target),
            is_fork_copy: Set(true),
            ..row.into()
        })).exec_with_returning_keys(txn).await?;
        // IDs are allocated in insertion order. RETURNING need not preserve row order.
        keys.sort_unstable();
        let remap = |id| ids.binary_search(&id).ok().and_then(|i| keys.get(i)).copied()
            .ok_or_else(|| DbErr::Custom("missing fork message".into()));

        let calls = tool_calls::Entity::find()
            .filter(tool_calls::Column::MessageId.is_in(ids.iter().copied())).all(txn).await?;
        if !calls.is_empty() {
            let rows = calls.into_iter().map(|call| Ok(tool_calls::ActiveModel {
                id: NotSet, message_id: Set(remap(call.message_id)?), ..call.into()
            })).collect::<Result<Vec<_>, DbErr>>()?;
            tool_calls::Entity::insert_many(rows).exec_without_returning(txn).await?;
        }
        let images = message_images::Entity::find()
            .filter(message_images::Column::MessageId.is_in(ids.iter().copied())).all(txn).await?;
        if !images.is_empty() {
            let rows = images.into_iter().map(|image| Ok(message_images::ActiveModel {
                id: NotSet, message_id: Set(remap(image.message_id)?), ..image.into()
            })).collect::<Result<Vec<_>, DbErr>>()?;
            message_images::Entity::insert_many(rows).exec_without_returning(txn).await?;
        }
        let links = message_files::Entity::find()
            .filter(message_files::Column::MessageId.is_in(ids.iter().copied())).all(txn).await?;
        if !links.is_empty() {
            let rows = links.into_iter().map(|link| Ok(message_files::ActiveModel {
                message_id: Set(remap(link.message_id)?),
                file_id: Set(*files.get(&link.file_id).ok_or_else(|| DbErr::Custom("missing fork attachment".into()))?),
                position: Set(link.position),
            })).collect::<Result<Vec<_>, DbErr>>()?;
            message_files::Entity::insert_many(rows).exec_without_returning(txn).await?;
        }
        Ok(())
    }
}
