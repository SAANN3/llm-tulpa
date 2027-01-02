import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {RuntimeStatus} from '../runtime/types'

export const startEngine = async (id: number): Promise<RuntimeStatus> => {
    const {data} = await axios.post<RuntimeStatus>(`${BACKEND_URL}/api/engines/start`, {id}, {timeout: 0})
    return data
}
