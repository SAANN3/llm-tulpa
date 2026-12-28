import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {MessagesResponse} from './types'

export interface GetMessagesQuery {
    chatId: number
    limit?: number
    skip?: number
    /** Only the messages newer than this id (limit and skip are then ignored) */
    afterId?: number
}

const HISTORY_TIMEOUT_MS = 30000

/** Fetches a chat's messages, newest first */
export const getMessages = async (query: GetMessagesQuery, signal?: AbortSignal): Promise<MessagesResponse> => {
    const {data} = await axios.get<MessagesResponse>(`${BACKEND_URL}/api/chats/messages`, {
        signal,
        timeout: HISTORY_TIMEOUT_MS,
        params: {chat_id: query.chatId, limit: query.limit, skip: query.skip, after_id: query.afterId},
    })
    return data
};
