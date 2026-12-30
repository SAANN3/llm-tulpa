import {useLayoutEffect, useRef} from 'react'
import type {CommandDefinition, CommandResult} from '../api/commands/types'
import type {useChatCommands} from '../hooks/use-chat-commands'
import {Frame, type FrameAction} from './frame'
import {Button, Div} from './primitives'
import '../styles/chat-commands.scss'

type Commands = ReturnType<typeof useChatCommands>

const Signature = ({command}: {command: CommandDefinition}) => <>
    /{command.name}
    {command.parameters.map(param => <span className="commands__argument" key={param.name}
        title={`${param.description} (${param.options?.map(option => option.value).join('|') ?? param.property_type})`}>
        {' '}{param.required ? `<${param.name}>` : `[${param.name}]`}
    </span>)}
</>

const Result = ({result, commands}: {result: CommandResult; commands: Commands}) => {
    const {index, choose, busy} = commands
    switch (result.type) {
        case 'text':
            return <Div className="commands__text">{result.text}</Div>
        case 'table':
            return result.rows.length ? <table>
                <thead><tr>{result.columns.map((column, i) => <th key={i}>{column}</th>)}</tr></thead>
                <tbody>{result.rows.map((row, i) => <tr key={i} className={index === i ? 'is-current' : ''}>
                    {row.map((cell, j) => <td key={j}>{cell}</td>)}
                </tr>)}</tbody>
            </table> : <Div>No entries.</Div>
        case 'select':
            return <>
                <strong>{result.title}</strong>
                {result.options.length === 0 && <Div>No options available.</Div>}
                {result.options.map((option, i) => <Button key={i} variant={index === i ? 'primary' : 'secondary'}
                    disabled={busy} className="commands__item" onClicked={() => choose(option)}>
                    <span>{option.selected ? '[x]' : '[ ]'} {option.label}</span>
                </Button>)}
            </>
        case 'open_chat':
            return null
    }
}

export const ChatCommands = ({commands}: {commands: Commands}) => {
    const {matches, index, setIndex, hint, response, error, busy, complete, close, token} = commands
    const list = useRef<HTMLDivElement>(null)
    const result = response?.result
    const count = result?.type === 'table' ? result.rows.length : result?.type === 'select' ? result.options.length : matches.length

    useLayoutEffect(() => {
        const box = list.current
        const row = box?.querySelector<HTMLElement>('.is-current, button[data-variant="primary"]')
        if (!box || !row) return
        const top = row.getBoundingClientRect().top - box.getBoundingClientRect().top
        const header = box.querySelector('thead')?.offsetHeight ?? 0
        if (top < header) box.scrollTop += top - header
        else if (top + row.offsetHeight > box.clientHeight) box.scrollTop += top + row.offsetHeight - box.clientHeight
    }, [index, count, result])

    if (!matches.length && !hint?.parameters.length && !response && !error && !busy) return null

    const move = (key: string) => {
        const box = list.current
        if (!box) return
        const height = box.querySelector<HTMLElement>('.is-current, button[data-variant="primary"]')?.offsetHeight || 1
        const page = Math.max(1, Math.floor(box.clientHeight / height) - 1)
        const step = key === 'Home' || key === 'End' ? count : key.startsWith('Page') ? page : 1
        const backwards = key === 'Home' || key.endsWith('Up')
        setIndex(Math.max(0, Math.min(count - 1, index + (backwards ? -step : step))))
    }
    const actions: FrameAction[] = []
    if (count && !busy) {
        actions.push(
            {keys: ['ArrowUp', 'ArrowDown'], shown: '↑ ↓', label: 'move', run: move, whileTyping: true},
            {keys: ['PageUp', 'PageDown'], shown: 'pgup pgdn', label: 'page', run: move, whileTyping: true},
            {keys: ['Home', 'End'], shown: 'home end', label: 'edges', run: move, whileTyping: true},
        )
        if (matches.length) actions.push({keys: ['Tab'], label: 'complete'}, {keys: ['Enter'], label: matches[index]?.name === token ? 'run' : 'insert'})
        if (result?.type === 'select') actions.push({keys: ['Enter'], label: 'select'})
        if (result?.type === 'table') actions.push({
            keys: ['ArrowLeft', 'ArrowRight'], shown: '← →', label: 'scroll', whileTyping: true,
            run: key => list.current?.scrollBy({left: (key === 'ArrowLeft' ? -1 : 1) * list.current.clientWidth / 2}),
        })
    }

    return <Frame className="commands" title={response ? '/' + response.name : '~/commands'}
                  actions={actions} onEscape={busy ? undefined : close} showCloseButton={!busy} onClose={close}>
        {count > 0 && <span className="commands__counter">{index + 1} / {count}</span>}
        {busy && <Div>Running…</Div>}
        {error && <Div className="commands__error">{error}</Div>}
        <Div ref={list} className="commands__scroll">
            {matches.map((command, i) => <Button key={command.name} className="commands__item commands__entry"
                variant={i === index ? 'primary' : 'secondary'} onClicked={() => complete(command)}>
                <span><Signature command={command}/></span>
                <span className="commands__description">{command.description}</span>
            </Button>)}
            {hint && <Signature command={hint}/>}
            {result && <Result result={result} commands={commands}/>}
        </Div>
    </Frame>
}
