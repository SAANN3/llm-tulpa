import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {ChatOut} from './types'

/** Forks a chat from a message into a new, independent one */
export const forkChat = async (chatId: number, messageId: number): Promise<ChatOut> => {
    return (await axios.post<ChatOut>(`${BACKEND_URL}/api/chats/fork`, {chat_id: chatId, message_id: messageId})).data
};
