import axios from 'axios'
import {BACKEND_URL} from '../../config'

export const deleteEngine = async (id: number): Promise<void> => {
    await axios.post(`${BACKEND_URL}/api/engines/delete`, {id})
}
