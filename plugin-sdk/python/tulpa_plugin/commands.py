"""User commands share tool parameter schemas but never enter the model's tool list."""

from __future__ import annotations

from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Literal, TypedDict

from .spec import Param

if TYPE_CHECKING:
    from .host import Host


@dataclass
class CommandSpec:
    name: str
    description: str
    parameters: list[Param]

    def to_json(self) -> dict[str, Any]:
        return {"name": self.name, "description": self.description, "parameters": [p.to_json() for p in self.parameters]}


@dataclass
class CommandContext:
    user_id: int
    chat_id: int
    host: Host


class ListedCommand(TypedDict):
    name: str
    description: str
    parameters: list[dict[str, Any]]


class CommandOption(TypedDict):
    label: str
    selected: bool
    arguments: dict[str, Any]


class CommandText(TypedDict):
    type: Literal["text"]
    text: str


class CommandTable(TypedDict):
    type: Literal["table"]
    columns: list[str]
    rows: list[list[str]]


class CommandSelect(TypedDict):
    type: Literal["select"]
    title: str
    options: list[CommandOption]


class CommandOpenChat(TypedDict):
    type: Literal["open_chat"]
    chat_id: int


CommandResult = CommandText | CommandTable | CommandSelect | CommandOpenChat
