import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {Engine, EngineIn} from './types'

export const updateEngine = async (id: number, input: EngineIn): Promise<Engine> => {
    const {data} = await axios.post<Engine>(`${BACKEND_URL}/api/engines/update`, {id, ...input})
    return data
}
