import type {Literal} from '../blueprints/types'
import type {PropertyInfo} from '../plugins/types'

export interface CommandDefinition {
    name: string
    description: string
    parameters: PropertyInfo[]
}

type Arguments = Record<string, Literal>

export type CommandInput =
    | {type: 'line'; line: string}
    | {type: 'named'; name: string; arguments: Arguments}

export interface CommandOption {
    label: string
    selected: boolean
    arguments: Arguments
}

export type CommandResult =
    | {type: 'text'; text: string}
    | {type: 'table'; columns: string[]; rows: string[][]}
    | {type: 'select'; title: string; options: CommandOption[]}
    | {type: 'open_chat'; chat_id: number}
