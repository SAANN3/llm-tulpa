import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {CommandInput, CommandResult} from './types'

export const executeCommand = async (chatId: number, input: CommandInput): Promise<CommandResult> =>
    (await axios.post<CommandResult>(`${BACKEND_URL}/api/commands/execute`, {chat_id: chatId, input})).data
