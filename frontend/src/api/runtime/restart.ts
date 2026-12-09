import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {RuntimeStatus} from './types'

/** Stops the model server and starts the same launch again (owner only) */
export const restartRuntime = async (): Promise<RuntimeStatus> => {
    const {data} = await axios.post<RuntimeStatus>(`${BACKEND_URL}/api/runtime/restart`)
    return data
}
