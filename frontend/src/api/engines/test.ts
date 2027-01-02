import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {EngineProbe} from './types'

export const testEngine = async (id: number, startIfStopped = false): Promise<EngineProbe> => {
    const {data} = await axios.post<EngineProbe>(
        `${BACKEND_URL}/api/engines/test`,
        {id, start_if_stopped: startIfStopped},
        {timeout: 0},
    )
    return data
}
