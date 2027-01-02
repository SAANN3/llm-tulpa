import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {Engine} from './types'

export const listEngines = async (): Promise<Engine[]> => {
    const {data} = await axios.get<{ engines: Engine[] }>(`${BACKEND_URL}/api/engines`)
    return data.engines
}
