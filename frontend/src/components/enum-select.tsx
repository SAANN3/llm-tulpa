import type {EnumOption} from '../api/plugins/types'
import {Select} from './primitives'

interface EnumSelectProps {
    options: EnumOption[]
    value: string
    optional?: boolean
    disabled?: boolean
    onChosen: (value: string) => void
}

export const EnumSelect = ({options, value, optional, disabled, onChosen}: EnumSelectProps) => {
    const labels = new Map(options.map(option => [option.value, option.label]))
    if (optional) labels.set('', 'Not set')
    return <Select values={[...labels.keys()]} selected={value} disabled={disabled} onChosen={onChosen}
                   labelFor={key => labels.get(key) ?? (key ? `${key} (unavailable)` : 'Choose a value')}/>
}
