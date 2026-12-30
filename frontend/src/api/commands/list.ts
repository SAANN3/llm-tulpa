import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {CommandDefinition} from './types'

export const listCommands = async (signal: AbortSignal): Promise<CommandDefinition[]> =>
    (await axios.get<CommandDefinition[]>(`${BACKEND_URL}/api/commands`, {signal})).data
