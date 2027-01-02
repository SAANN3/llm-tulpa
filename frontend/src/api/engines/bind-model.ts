import axios from 'axios'
import {BACKEND_URL} from '../../config'
import type {BindEngineModelOut, BindEngineModelRequest} from './types'

export const bindEngineModel = async (req: BindEngineModelRequest): Promise<BindEngineModelOut> => {
    const {data} = await axios.post<BindEngineModelOut>(`${BACKEND_URL}/api/engines/bind_model`, req)
    return data
}
