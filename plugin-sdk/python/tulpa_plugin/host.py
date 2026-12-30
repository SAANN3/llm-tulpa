"""What the plugin asks of the backend."""

from __future__ import annotations

from pathlib import Path
from typing import Any, Literal, Sequence

from .commands import CommandResult, CommandSpec, ListedCommand
from .connection import Connection, ProtocolError

LEVELS = ("error", "warn", "info", "debug")
#: What `subscribe` accepts. The same words are the `type` of an `on_event`.
KINDS = (
    "message_stored", "run_started", "run_finished", "tool_started", "tool_finished",
    "chat_created", "chat_deleted", "messages_removed", "model_changed",
    "job_started", "job_finished", "compaction_started", "compaction_finished",
)


class Host:
    """A handle for what the plugin asks of the backend: its log, its database, its folders."""

    def __init__(self, connection: Connection):
        self._connection = connection

    @property
    def data_dir(self) -> Path | None:
        """The folder that is the plugin's own for files; the backend does not create it"""
        path = self._connection.info.get("data_dir")
        return Path(path) if path else None

    @property
    def plugin_dir(self) -> Path | None:
        """The folder the plugin's own files (its code, its manifest) are in"""
        path = self._connection.info.get("plugin_dir")
        return Path(path) if path else None

    async def replace_global_commands(self, commands: Sequence[CommandSpec]) -> None:
        await self._connection.call("commands.replace_global", {"commands": [c.to_json() for c in commands]})

    async def replace_user_commands(self, user_id: int, commands: Sequence[CommandSpec]) -> None:
        await self._connection.call("commands.replace_user", {"user_id": user_id, "commands": [c.to_json() for c in commands]})

    async def list_commands(self) -> list[ListedCommand]:
        return await self._connection.call("commands.list", {})

    async def execute_command(self, chat_id: int, name: str, arguments: dict[str, Any]) -> CommandResult:
        data = {"type": "named", "name": name, "arguments": arguments}
        return await self._connection.call("commands.execute", {"chat_id": chat_id, "input": data})

    async def subscribe(self, kind: str) -> None:
        """Ask to be told about one kind of event. Call it from `enable`: a subscription ends when the plugin is switched off
        or its process exits, and the next `enable` subscribes again. `on_event` then receives each one."""
        if kind not in KINDS:
            raise ValueError(f"unknown event {kind!r}")
        await self._connection.call("events.subscribe", {"kind": kind})

    async def unsubscribe(self, kind: str) -> None:
        """Stop being told about `kind`."""
        if kind not in KINDS:
            raise ValueError(f"unknown event {kind!r}")
        await self._connection.call("events.unsubscribe", {"kind": kind})

    async def log(self, message: str, level: str = "info") -> None:
        """A line in the backend's log and on the plugin's page"""
        try:
            await self._connection.call("log", {"level": level if level in LEVELS else "info", "message": message})
        except ProtocolError:
            # A log line that cannot be delivered is not worth failing the call for
            pass

    async def agent_create_chat(self, name: str) -> int:
        """Create an ordinary owner chat with the owner's current defaults."""
        answer = await self._connection.call("agent.create_chat", {"name": name})
        if not isinstance(answer, dict) or type(answer.get("chat_id")) is not int:
            raise ProtocolError("agent.create_chat did not return a chat id")
        return answer["chat_id"]

    async def agent_list_chats(self, query: str | None = None, *, limit: int = 50, skip: int = 0) -> dict[str, Any]:
        """Get chats (id and name) and total for an optional name search, newest activity first."""
        page = await self._connection.call("agent.list_chats", {"query": query, "limit": limit, "skip": skip})
        if not isinstance(page, dict) or not isinstance(page.get("chats"), list) or type(page.get("total")) is not int:
            raise ProtocolError("agent.list_chats did not return a chat page")
        return page

    async def agent_post(
        self, chat_id: int, text: str, *, mode: Literal["send", "append"],
        role: Literal["user", "assistant"] = "user", images: Sequence[str] = (),
        file_ids: Sequence[int] = (), think: bool | str | None = None,
    ) -> int:
        """Queue a message in an existing owner chat. Match the returned id to queue_id in
        message_stored and, for send, run_finished. Only append accepts assistant messages."""
        answer = await self._connection.call("agent.post", {
            "chat_id": chat_id, "text": text, "mode": mode, "role": role,
            "images": list(images), "file_ids": list(file_ids), "think": think,
        })
        if not isinstance(answer, dict) or type(answer.get("queue_id")) is not int:
            raise ProtocolError(f"agent.post answered {answer!r}, not a queue receipt")
        return answer["queue_id"]

    async def agent_reply(self, conversation: str, text: str, *, title: str | None = None, images: Sequence[str] = (), think: bool = False) -> str:
        """Has the plugin's own agent answer a message: a model with no tools and a chat of its own for each `conversation`, where
        the same conversation always has the same chat, which is how the model remembers what was said before. `title` names a
        conversation's chat the first time. `images` are base64, without a data-URL prefix. It waits as long as the model takes."""
        answer = await self._connection.call("agent.reply", {"conversation": conversation, "title": title, "text": text, "images": list(images), "think": think})
        if not isinstance(answer, dict) or not isinstance(answer.get("content"), str):
            raise ProtocolError(f"agent.reply answered {answer!r}, not a reply")
        return answer["content"]

    async def db_query(self, sql: str, params: Sequence[Any] = ()) -> list[dict[str, Any]]:
        """Runs a statement that returns rows (a SELECT, or an INSERT/UPDATE/DELETE with RETURNING) in the plugin's database
        and gives them as a list of dicts keyed by column name. `params` fill `$1`, `$2`...: each goes to Postgres as text,
        bigint, double precision, boolean, or jsonb for a list or dict, so a column of another type needs a cast in the SQL
        (`$1::timestamptz`), and so does `None`. Needs `[database]` in the manifest. The error carries Postgres's message
        and SQLSTATE."""
        rows = await self._connection.call("db.query", {"sql": sql, "params": list(params)})
        if not isinstance(rows, list):
            raise ProtocolError(f"db.query answered {rows!r}, not a list of rows")
        return rows

    async def db_execute(self, sql: str, params: Sequence[Any] = ()) -> int:
        """Runs a statement and gives the number of rows it changed"""
        return int(await self._connection.call("db.execute", {"sql": sql, "params": list(params)}))

    async def db_batch(self, statements: Sequence[tuple[str, Sequence[Any]]]) -> list[int]:
        """Runs the statements in one transaction, all or none, and gives how many rows each changed"""
        done = await self._connection.call("db.batch", {"statements": [{"sql": sql, "params": list(params)} for sql, params in statements]})
        return [int(n) for n in done]
