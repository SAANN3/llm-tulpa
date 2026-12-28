import {useEffect, useState} from 'react'
import {Minus, Plus} from 'pixelarticons/react'
import '../styles/plugin-settings.scss'
import type {PluginInfo, PropertyInfo, PropertyType} from '../api/plugins/types'
import type {ModelChoice} from '../utils/model-choice.ts'
import {EnumSelect} from './enum-select'
import {PluginModelField} from './plugin-model.tsx'
import {Button, Div, Input, Label, TextField, ToggleSwitch} from './primitives'

export interface PluginSettingsProps {
    plugin: PluginInfo
    getSchema: (pluginName: string, pluginSubname: string) => Promise<PropertyInfo[]>
    getHelp: (pluginName: string, pluginSubname: string) => Promise<string>
    onSave: (settings: Record<string, unknown>) => Promise<void>
    /** Chooses the model the plugin's chats run on; `null` takes the choice away */
    onModel: (choice: ModelChoice | null) => Promise<void>
    onBack: () => void
}

/** Trims and drops empty entries from an array field's values */
const cleanList = (items: string[]): string[] => items.map((item) => item.trim()).filter((item) => item.length > 0);

const arrayChoice = (field: PropertyInfo) =>
    typeof field.items === 'object' && field.items.property_type === 'enum' ? field.items : undefined

const defaultTextFor = (type: PropertyType): string => type === 'object' ? '{}' : '';

/** A short description of what kind of value a field expects, with an example */
const typeHint = (type: PropertyType): string | null => {
    switch (type) {
        case 'string':
            return 'Text — e.g. my-value'
        case 'number':
            return 'Number — e.g. 3.14'
        case 'integer':
            return 'Integer — e.g. 42'
        case 'array':
            return 'One value per row — e.g. value1'
        case 'object':
            return 'JSON object — e.g. {"key": "value"}'
        case 'enum':
        case 'boolean':
            return null
    }
};

/** A settings form built generically from a plugin's own schema */
export const PluginSettings = ({plugin, getSchema, getHelp, onSave, onModel, onBack}: PluginSettingsProps) => {
    const [schema, setSchema] = useState<PropertyInfo[] | null>(null)
    const [help, setHelp] = useState<string | null>(null)
    const [helpExpanded, setHelpExpanded] = useState(false)
    const [textValues, setTextValues] = useState<Record<string, string>>({})
    const [boolValues, setBoolValues] = useState<Record<string, boolean>>({})
    const [arrayValues, setArrayValues] = useState<Record<string, string[]>>({})
    const [error, setError] = useState<string | null>(null)
    const [saving, setSaving] = useState(false)

    // The form is keyed by plugin. A model change refreshes the list without discarding this draft.
    const [initialSettings] = useState(() => plugin.settings ?? plugin.rejected_settings ?? {})

    useEffect(() => {
        setSchema(null)
        setHelp(null)
        setHelpExpanded(false)
        setError(null)

        getHelp(plugin.plugin_name, plugin.plugin_subname).then(setHelp)

        getSchema(plugin.plugin_name, plugin.plugin_subname).then((fields) => {
            const text: Record<string, string> = {}
            const bools: Record<string, boolean> = {}
            const arrays: Record<string, string[]> = {}

            for (const field of fields) {
                const value = initialSettings[field.name]
                if (field.property_type === 'boolean') {
                    bools[field.name] = typeof value === 'boolean' ? value : false
                } else if (field.property_type === 'array') {
                    arrays[field.name] = Array.isArray(value) ? value.map((item) => String(item)) : []
                } else if (field.property_type === 'object') {
                    text[field.name] = value === undefined ? defaultTextFor('object') : JSON.stringify(value, null, 2)
                } else {
                    text[field.name] = value === undefined ? field.default ?? '' : String(value)
                }
            }

            setTextValues(text)
            setBoolValues(bools)
            setArrayValues(arrays)
            setSchema(fields)
        })
    }, [plugin.plugin_name, plugin.plugin_subname, initialSettings, getHelp, getSchema])

    const onSubmit = async () => {
        if (!schema) return
        setError(null)

        const settings: Record<string, unknown> = {}
        try {
            for (const field of schema) {
                if (field.property_type === 'enum') {
                    const value = textValues[field.name] ?? ''
                    if (!value && !field.required && !field.default) continue
                    if (!field.options?.some(option => option.value === value)) {
                        throw new Error(`Choose an available value for "${field.name}".`)
                    }
                    settings[field.name] = value
                } else if (field.property_type === 'boolean') {
                    settings[field.name] = boolValues[field.name] ?? false
                } else if (field.property_type === 'number' || field.property_type === 'integer') {
                    const raw = textValues[field.name] ?? ''
                    const num = Number(raw)
                    if (raw.trim() === '' || Number.isNaN(num)) throw new Error(`"${field.name}" must be a number.`)
                    settings[field.name] = num
                } else if (field.property_type === 'array') {
                    const items = arrayValues[field.name] ?? []
                    const choice = arrayChoice(field)
                    if (choice && items.some(item => !choice.options?.some(option => option.value === item))) {
                        throw new Error(`Choose an available value for each row in "${field.name}".`)
                    }
                    const list = choice ? items : cleanList(items)
                    if (field.required && list.length === 0) throw new Error(`"${field.name}" is required.`)
                    settings[field.name] = list
                } else if (field.property_type === 'object') {
                    const raw = textValues[field.name] || defaultTextFor('object')
                    let parsed: unknown
                    try {
                        parsed = JSON.parse(raw)
                    } catch {
                        throw new Error(`"${field.name}" must be valid JSON.`)
                    }
                    if (Array.isArray(parsed) || typeof parsed !== 'object' || parsed === null) {
                        throw new Error(`"${field.name}" must be a JSON object, e.g. {}.`)
                    }
                    settings[field.name] = parsed
                } else {
                    const raw = textValues[field.name] ?? ''
                    if (field.required && raw.trim() === '') throw new Error(`"${field.name}" is required.`)
                    settings[field.name] = raw
                }
            }
        } catch (err) {
            setError(err instanceof Error ? err.message : 'Some fields are invalid.')
            return
        }

        setSaving(true)
        try {
            await onSave(settings)
            onBack()
        } catch {
            setError('Failed to save settings.')
            setSaving(false)
        }
    }

    const addArrayItem = (field: PropertyInfo) =>
        setArrayValues((prev) => ({...prev, [field.name]: [...(prev[field.name] ?? []), arrayChoice(field)?.default ?? '']}))

    const updateArrayItem = (fieldName: string, index: number, value: string) =>
        setArrayValues((prev) => ({
            ...prev,
            [fieldName]: (prev[fieldName] ?? []).map((item, i) => (i === index ? value : item)),
        }))

    const removeArrayItem = (fieldName: string, index: number) =>
        setArrayValues((prev) => ({...prev, [fieldName]: (prev[fieldName] ?? []).filter((_, i) => i !== index)}))

    return (
        <Div className="vbox plugin-settings">
            <Label className="plugin-settings__heading" text={`${plugin.plugin_subname} settings`}/>

            <Div className="vbox plugin-settings__scroll">
                {help ? (
                    <Div className="vbox plugin-settings__help">
                        <Div className="plugin-settings__help-head">
                            <Label className="section-heading plugin-settings__label" text="How to use"/>
                            <Button
                                className="plugin-settings__help-toggle"
                                variant="secondary"
                                text={helpExpanded ? 'Hide' : 'Show'}
                                onClicked={() => setHelpExpanded((prev) => !prev)}
                            />
                        </Div>
                        {helpExpanded ?
                            <Label variant="secondary" className="plugin-settings__help-text" text={help}/> : null}
                    </Div>
                ) : null}

                {plugin.uses_agent ? <PluginModelField model={plugin.model} onChosen={onModel}/> : null}

                {schema === null ? (
                    <Label variant="secondary" text="Loading…"/>
                ) : (
                    schema.map((field) => (
                        <Div className="vbox plugin-settings__field" key={field.name}>
                            <Div className="plugin-settings__field-head">
                                <Label className="section-heading plugin-settings__label" text={field.name}/>
                                {field.property_type === 'boolean' ? (
                                    <ToggleSwitch
                                        toggled={boolValues[field.name] ?? false}
                                        onToggled={(toggled) => setBoolValues((prev) => ({
                                            ...prev,
                                            [field.name]: toggled
                                        }))}
                                    />
                                ) : null}
                            </Div>
                            {field.property_type === 'boolean' ? null : field.property_type === 'enum' ? (
                                <EnumSelect options={field.options ?? []} value={textValues[field.name] ?? ''}
                                            optional={!field.required && !field.default}
                                            onChosen={value => setTextValues(prev => ({...prev, [field.name]: value}))}/>
                            ) : field.property_type === 'object' ? (
                                <TextField
                                    className="mono plugin-settings__object"
                                    text={textValues[field.name] ?? ''}
                                    onChanged={(text) => setTextValues((prev) => ({...prev, [field.name]: text}))}
                                />
                            ) : field.property_type === 'array' ? (
                                <Div className="vbox plugin-settings__array">
                                    {(arrayValues[field.name] ?? []).map((item, index) => (
                                        // eslint-disable-next-line react/no-array-index-key -- rows have no other stable id, and are always read/written by this same index anyway
                                        <Div key={index} className="plugin-settings__array-row">
                                            {arrayChoice(field) ? (
                                                <EnumSelect options={arrayChoice(field)?.options ?? []} value={item}
                                                            onChosen={value => updateArrayItem(field.name, index, value)}/>
                                            ) : (
                                                <Input className="plugin-settings__array-input" text={item}
                                                       onChanged={text => updateArrayItem(field.name, index, text)}/>
                                            )}
                                            <Div className="plugin-settings__row-button"
                                                 onClick={() => removeArrayItem(field.name, index)}>
                                                <Minus width={16} height={16}/>
                                            </Div>
                                        </Div>
                                    ))}
                                    <Div className="plugin-settings__row-button plugin-settings__row-button--full"
                                         onClick={() => addArrayItem(field)}>
                                        <Plus width={16} height={16}/>
                                    </Div>
                                </Div>
                            ) : (
                                <Input
                                    text={textValues[field.name] ?? ''}
                                    onChanged={(text) => setTextValues((prev) => ({...prev, [field.name]: text}))}
                                />
                            )}
                            {typeHint(field.property_type) ? (
                                <Label className="mono plugin-settings__hint" variant="secondary"
                                       text={typeHint(field.property_type)!}/>
                            ) : null}
                            <Label variant="secondary" className="plugin-settings__desc" text={field.description}/>
                        </Div>
                    ))
                )}
            </Div>

            {error ? <Label className="plugin-settings__error" text={error}/> : null}

            <Div className="plugin-settings__actions">
                <Button className="plugin-settings__action" variant="secondary" text="Cancel" onClicked={onBack}/>
                <Button className="plugin-settings__action" text="Save" onClicked={onSubmit}
                        disabled={schema === null || saving}/>
            </Div>
        </Div>
    )
};
