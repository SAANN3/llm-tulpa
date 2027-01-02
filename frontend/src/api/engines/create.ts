import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {Engine, EngineIn} from './types'

export const createEngine = async (input: EngineIn): Promise<Engine> => {
    const {data} = await axios.post<Engine>(`${BACKEND_URL}/api/engines`, input)
    return data
}
