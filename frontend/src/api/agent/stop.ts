import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {StopTarget} from './types'

export const stopTurn = async (chatId: number, target: StopTarget, startedAt: string | null): Promise<void> => {
    await axios.post(`${BACKEND_URL}/api/agent/stop`, {chat_id: chatId, target, started_at: startedAt})
};
