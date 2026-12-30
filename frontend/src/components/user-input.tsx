import type {ChangeEvent, CSSProperties, DragEvent} from 'react'
import {useEffect, useRef, useState} from 'react'
import {getHttpsAddress} from '../api/tls/https-address.ts'
import type {ThinkChoice} from '../api/agent/types'
import {uploadFile} from '../api/files/upload'
import {formatBytes} from '../utils/format-bytes.ts'
import {ChatCommands} from './chat-commands'
import {useChatCommands} from '../hooks/use-chat-commands'
import {useComposerDraft} from '../hooks/use-composer-draft.ts'
import {debugLog} from '../utils/debug.ts'
import {getThinkingCapability, type ThinkingModel} from '../api/llm/thinking-capability.ts'
import {useThinkingDefaults} from '../hooks/use-thinking-defaults.ts'
import {firstOffered, offeredLevels} from '../utils/thinking-level.ts'
import {Attachment as AttachmentIcon} from 'pixelarticons/react'
import '../styles/user-input.scss'
import {useAuth} from '../context/use-auth.ts'
import {useSpeechInput} from '../hooks/use-speech-input.ts'
import {useSttStatus} from '../hooks/use-stt-status.ts'
import {Attachment} from './attachment.tsx'
import {MicrophoneButton} from './microphone-button.tsx'
import {VoiceStatus} from './voice-status.tsx'
import {VoiceHintPopup, type VoiceHint} from './popups/voice-hint-popup.tsx'
import {ModelMenu, type ThinkingLevels} from './model-menu.tsx'
import {Button, Div, Label, TextField} from './primitives'
import type {ModelChoice} from '../utils/model-choice.ts'

export interface UserInputProps {
    text?: string
    blocked: boolean
    className?: string
    onSended: (text: string, think: ThinkChoice, images: string[], fileIds: number[]) => Promise<void> | void
    style?: CSSProperties
    placeholder?: string
    clearOnSend?: boolean
    inputDisabled?: boolean
    initialThink?: boolean
    /** The level the chat was last sent with; the composer starts on it when the model still offers it, else on the model's default */
    savedLevel?: string | null
    /** A line of what to write next, shown faded in the empty box; Tab or a tap on its hint puts it in the box */
    suggestion?: string | null
    chatId?: number
    /** The key the composer's draft is kept under: the chat id, or a fixed string for the new-chat page */
    draftKey?: string
    /** A message being edited: its text and attachments fill the composer until it is sent or cancelled. `key` tells one edit from the next. */
    editing?: { key: number; text: string; images: string[]; fileIds: number[] } | null
    onCancelEdit?: () => void
    /** The model the message goes to, shown on the model button; the thinking options are re-read when it changes */
    modelChoice?: ModelChoice | null
    onModelPicked?: (choice: ModelChoice) => void
    /** For a new chat's model that isn't the user's default: marks the button and offers going back to the default */
    onUseDefault?: () => void
    /** The user's default model, marked in the model menu where a pick is only for a new chat */
    defaultChoice?: ModelChoice | null
    /** For a chat that doesn't exist yet (the home page): the model picked for it, whose thinking options are offered instead of the default model's */
    startModel?: ThinkingModel | null
    /** For a new chat: opens the tool selection. Set when that selection is not the user's default, so the button is marked. */
    onTools?: () => void
    toolsCustom?: boolean
}

const DEFAULT_PLACEHOLDER = 'Message...'
const coarsePointer = window.matchMedia('(pointer: coarse)')

/** A file on its way to the backend: how much of it has been sent */
interface Uploading {
    id: number
    name: string
    loaded: number
    total: number
}

/** Reads a file into raw base64 with no data-URL prefix */
const readFileAsBase64 = (file: File): Promise<string> => new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
        const dataUrl = reader.result as string
        resolve(dataUrl.slice(dataUrl.indexOf(',') + 1))
    }
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(file)
});

const isImageFile = (file: File): boolean => file.type.startsWith('image/');

/** What was in the box before speaking began, then the words understood so far */
const withSpoken = (before: string, spoken: string): string =>
    before.trim() && spoken ? `${before.trimEnd()} ${spoken}` : before + spoken;

/** The chat composer: holds draft text and attachments, and sends on Enter or click */
export const UserInput = ({
    text,
    blocked,
    onSended,
    style,
    className,
    placeholder = DEFAULT_PLACEHOLDER,
    clearOnSend = true,
    inputDisabled,
    initialThink = true,
    savedLevel,
    suggestion,
    chatId,
    draftKey,
    modelChoice,
    onModelPicked,
    onUseDefault,
    defaultChoice,
    startModel,
    onTools,
    toolsCustom,
    editing,
    onCancelEdit,
}: UserInputProps) => {
    const {value, setValue, images, setImages, fileIds, setFileIds, cancelEdit, sent} = useComposerDraft(draftKey, editing, text)
    const [think, setThink] = useState(initialThink)
    const [thinkingModes, setThinkingModes] = useState<string[] | null>(null)
    // Until the model is asked, it is taken to think: the switch has always been on by default
    const [canThink, setCanThink] = useState(true)
    const [thinkMode, setThinkMode] = useState<string | null>(null)
    // Set by the user's own pick (or by a start without thinking), after which what the chat or the model remembers no longer moves the level
    const levelChosen = useRef(!initialThink)
    const thinkingDefaults = useThinkingDefaults()
    const defaultLevel = thinkingDefaults.levelFor(modelChoice?.provider, modelChoice?.model)
    const [uploading, setUploading] = useState(false)
    const [uploads, setUploads] = useState<Uploading[]>([])
    const [uploadError, setUploadError] = useState<string | null>(null)
    const uploadCount = useRef(0)
    const [draggingOver, setDraggingOver] = useState(false)
    const textareaRef = useRef<HTMLTextAreaElement>(null)
    const commands = useChatCommands(editing ? undefined : chatId, value, text => {
        setValue(text)
        if (text) textareaRef.current?.focus()
    })
    const fileInputRef = useRef<HTMLInputElement>(null)
    const dragDepthRef = useRef(0)
    // Guards against a second send while the first is still in flight: the field is only cleared
    // once the send is confirmed, so without it a fast double-click would send twice
    const sendingRef = useRef(false)

    // Voice input: what is understood goes into the box as it comes, after whatever was already there
    const {user} = useAuth()
    const {status: speech} = useSttStatus()
    const spokenFrom = useRef('')
    const [voiceHint, setVoiceHint] = useState<VoiceHint | null>(null)
    const [httpsAddress, setHttpsAddress] = useState<string | null>(null)
    const voice = useSpeechInput((spoken) => setValue(withSpoken(spokenFrom.current, spoken)))
    const secure = window.isSecureContext && navigator.mediaDevices?.getUserMedia != null
    const voiceHintNow: VoiceHint | null = !secure ? {kind: 'insecure'} : speech != null && !speech.ready ? {kind: 'no-model'} : null
    useEffect(() => {
        // Only a page that can't record has any use for the address of one that can
        if (!secure) void getHttpsAddress().then(setHttpsAddress)
    }, [secure])
    // What went wrong is said in a popup: it can be long, and the footer has no room for it
    const voiceError = voice.error
    useEffect(() => {
        if (voiceError) setVoiceHint({kind: 'error', message: voiceError})
    }, [voiceError])
    const onMicrophone = () => {
        if (blocked) return
        if (voiceHintNow) return setVoiceHint(voiceHintNow)
        if (voice.state === 'idle') spokenFrom.current = value
        voice.toggle()
    }
    // Escape drops what was spoken: the box goes back to what it held; Enter ends the input and keeps the text
    const voiceState = voice.state
    const cancelVoice = voice.cancel
    useEffect(() => {
        if (voiceState !== 'listening') return
        const onKey = (e: KeyboardEvent) => {
            if (e.key !== 'Escape') return
            e.preventDefault()
            cancelVoice()
            setValue(spokenFrom.current)
        }
        window.addEventListener('keydown', onKey)
        return () => window.removeEventListener('keydown', onKey)
    }, [voiceState, cancelVoice, setValue])
    // Back to the box when the words are in, ready for a correction or Enter
    const wasListening = useRef(false)
    useEffect(() => {
        if (voiceState === 'idle' && wasListening.current) textareaRef.current?.focus()
        wasListening.current = voiceState !== 'idle'
    }, [voiceState])

    // The draft hook loads the message; the box just needs the caret in it
    const editKey = editing?.key
    useEffect(() => {
        if (editKey != null) textareaRef.current?.focus()
    }, [editKey])

    useEffect(() => {
        const el = textareaRef.current
        if (!el) return

        el.style.height = 'auto'
        el.style.height = `${el.scrollHeight}px`
    }, [value])

    // Primitives, so the effect runs when the picked model changes and not whenever the parent builds a new object
    const startProvider = startModel?.provider
    const startName = startModel?.model
    useEffect(() => {
        let cancelled = false
        getThinkingCapability(chatId, startName && startProvider ? {model: startName, provider: startProvider} : null).then(
            (capability) => {
                if (cancelled) return
                setCanThink(capability.kind !== 'unsupported')
                if (capability.kind === 'graduated') {
                    setThinkingModes(capability.modes)
                    if (!capability.modes.includes('off')) setThink(true)
                    // The chosen level stays only while the model offers it
                    setThinkMode((current) => (current != null && capability.modes.includes(current) ? current : capability.modes[0] ?? null))
                } else {
                    setThinkMode(null)
                    setThinkingModes(null)
                }
            },
            () => {
                if (!cancelled) {
                    setThinkingModes(null)
                    setThinkMode(null)
                }
            },
        )
        return () => {
            cancelled = true
        }
    }, [chatId, modelChoice?.provider, modelChoice?.model, modelChoice?.profileId, startProvider, startName])

    // A chat starts on the level it was last sent with, a new one on the model's default; each only while the model offers it
    useEffect(() => {
        levelChosen.current = !initialThink
        // eslint-disable-next-line react-hooks/exhaustive-deps -- a different chat starts over; a changed prop is not one
    }, [chatId])
    useEffect(() => {
        if (levelChosen.current || !canThink) return
        const level = firstOffered([savedLevel, defaultLevel], thinkingModes)
        if (level == null) return
        setThink(level !== 'off')
        if (level !== 'off' && thinkingModes?.includes(level)) setThinkMode(level)
    }, [savedLevel, defaultLevel, thinkingModes, canThink])

    // Only offer the controls supported by this template.
    const thinking: ThinkingLevels | null = !canThink ? null : thinkingModes
        ? {levels: offeredLevels(thinkingModes), selected: think ? thinkMode ?? thinkingModes[0] ?? 'off' : 'off'}
        : {levels: offeredLevels(null), selected: think ? 'on' : 'off'}
    const chooseThinking = (level: string) => {
        levelChosen.current = true
        setThink(level !== 'off')
        if (level !== 'off' && thinkingModes?.includes(level)) setThinkMode(level)
    }
    const chooseDefault = (level: string | null) => {
        if (modelChoice) void thinkingDefaults.choose(modelChoice.provider, modelChoice.model, level)
    }

    // Shown only while there is nothing in the box and nothing is being said or edited
    const suggestionShown = suggestion && value.length === 0 && !editing && !commands.busy && !commands.response && voice.state === 'idle' ? suggestion : null
    const takeSuggestion = () => {
        if (!suggestionShown) return
        setValue(suggestionShown)
        textareaRef.current?.focus()
    }

    const canSend = (value.trim().length > 0 || images.length > 0 || fileIds.length > 0) && !uploading

    const send = async () => {
        if (blocked || commands.busy || !canSend || sendingRef.current) return
        if (commands.active) {
            textareaRef.current?.focus()
            commands.submit(images.length > 0 || fileIds.length > 0)
            return
        }
        sendingRef.current = true
        const thinkChoice: ThinkChoice = !think ? false : thinkMode ?? true
        try {
            await onSended(commands.message, thinkChoice, images, fileIds)
        } catch {
            return  // the send failed: keep the draft so the user can retry
        } finally {
            sendingRef.current = false
        }
        sent(clearOnSend)
    }

    const addFiles = async (files: File[]) => {
        const imageFiles = files.filter(isImageFile)
        const otherFiles = files.filter((file) => !isImageFile(file))

        if (imageFiles.length > 0) {
            const encoded = await Promise.all(imageFiles.map(readFileAsBase64))
            setImages((prev) => [...prev, ...encoded])
        }

        if (otherFiles.length > 0) {
            setUploading(true)
            setUploadError(null)
            const started: Uploading[] = otherFiles.map((file) => ({id: ++uploadCount.current, name: file.name, loaded: 0, total: file.size}))
            setUploads((prev) => [...prev, ...started])
            // One file failing must not throw away the others that went through
            const results = await Promise.allSettled(otherFiles.map((file, i) => {
                const id = started[i].id
                debugLog('upload', 'start', file.name, file.size)
                return uploadFile(file, chatId, undefined, (loaded, total) => setUploads((prev) => prev.map((u) => (u.id === id ? {...u, loaded, total} : u))))
                    .finally(() => setUploads((prev) => prev.filter((u) => u.id !== id)))
            }))
            const failed = otherFiles.filter((_, i) => results[i].status === 'rejected')
            results.forEach((result, i) => debugLog('upload', result.status === 'fulfilled' ? 'done' : 'failed', otherFiles[i].name, result.status === 'rejected' ? result.reason : ''))
            setFileIds((prev) => [...prev, ...results.flatMap((result) => (result.status === 'fulfilled' ? [result.value.id] : []))])
            if (failed.length > 0) setUploadError(`Could not upload ${failed.map((file) => file.name).join(', ')}.`)
            setUploading(false)
        }
    }

    const onFilePicked = (e: ChangeEvent<HTMLInputElement>) => {
        const files = Array.from(e.target.files ?? [])
        e.target.value = ''
        void addFiles(files)
    }

    const inputIsDisabled = (inputDisabled ?? blocked) || voice.state !== 'idle'
    const dropDisabled = inputIsDisabled || uploading || commands.busy
    const isFileDrag = (e: DragEvent<HTMLDivElement>) => e.dataTransfer.types.includes('Files')

    const onDragEnter = (e: DragEvent<HTMLDivElement>) => {
        if (dropDisabled || !isFileDrag(e)) return
        e.preventDefault()
        dragDepthRef.current += 1
        setDraggingOver(true)
    }

    const onDragOver = (e: DragEvent<HTMLDivElement>) => {
        if (dropDisabled || !isFileDrag(e)) return
        e.preventDefault()
    }

    const onDragLeave = (e: DragEvent<HTMLDivElement>) => {
        if (dropDisabled || !isFileDrag(e)) return
        e.preventDefault()
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1)
        if (dragDepthRef.current === 0) setDraggingOver(false)
    }

    const onDrop = (e: DragEvent<HTMLDivElement>) => {
        if (dropDisabled) return
        e.preventDefault()
        dragDepthRef.current = 0
        setDraggingOver(false)
        const files = Array.from(e.dataTransfer.files)
        if (files.length > 0) void addFiles(files)
    }

    const removeImage = (index: number) => setImages((prev) => prev.filter((_, i) => i !== index))
    const removeFileId = (id: number) => setFileIds((prev) => prev.filter((fileId) => fileId !== id))

    return (
        <>
        {voice.state !== 'idle' ? <VoiceStatus className={className} state={voice.state} levels={voice.levels} startedAt={voice.startedAt} onStop={voice.toggle}/> : null}
        {voice.state === 'idle' && <ChatCommands commands={commands}/>}
        <Div
            onDragEnter={onDragEnter}
            onDragOver={onDragOver}
            onDragLeave={onDragLeave}
            onDrop={onDrop}
            className={['composer', draggingOver && 'composer--dragging', className].filter(Boolean).join(' ')}
            style={style}
        >
            {draggingOver ? (
                <Div className="vbox center composer__overlay">
                    <Label className="composer__overlay-text" text="Drop to attach"/>
                </Div>
            ) : null}
            {editing ? (
                <Div className="composer__editing">
                    <Label variant="secondary" text="Editing a message — sending replaces it and everything after it"/>
                    <Button variant="secondary" text="Cancel" onClicked={() => {
                        cancelEdit()
                        onCancelEdit?.()
                    }}/>
                </Div>
            ) : null}
            {uploads.length > 0 ? (
                <Div className="composer__uploads">
                    {uploads.map((upload) => (
                        <Div key={upload.id} className="composer__upload">
                            <Div className="composer__upload-head">
                                <Label className="composer__upload-name" text={upload.name}/>
                                <Label variant="secondary" className="composer__upload-detail"
                                       text={upload.loaded < upload.total ? `${formatBytes(upload.loaded)} / ${formatBytes(upload.total)}` : 'processing…'}/>
                            </Div>
                            <Div className="composer__upload-bar">
                                <Div className="composer__upload-bar-fill"
                                     style={{'--fraction': upload.total > 0 ? Math.min(1, upload.loaded / upload.total) : 0} as CSSProperties}/>
                            </Div>
                        </Div>
                    ))}
                </Div>
            ) : null}
            {uploadError ? <Label className="composer__upload-error" text={uploadError}/> : null}
            {images.length > 0 || fileIds.length > 0 ? (
                <Div className="composer__attachments">
                    {images.map((image, index) => (
                        <Attachment key={`image-${index}`} kind="image" image={image}
                                    onRemove={() => removeImage(index)}/>
                    ))}
                    {fileIds.map((id) => (
                        <Attachment key={`file-${id}`} kind="file" fileId={id} onRemove={() => removeFileId(id)}/>
                    ))}
                </Div>
            ) : null}
            {suggestionShown ? <Button className="composer__take" variant="secondary" text="Use suggestion" onClicked={takeSuggestion}/> : null}
            <input ref={fileInputRef} type="file" multiple onChange={onFilePicked} style={{display: 'none'}}/>
            <TextField
                ref={textareaRef}
                className="composer__input"
                text={value}
                onChanged={setValue}
                placeholder={suggestionShown ?? placeholder}
                disabled={inputIsDisabled}
                readOnly={commands.busy}
                onKeyDown={(e) => {
                    if (e.nativeEvent.isComposing || e.shiftKey) {
                        e.stopPropagation()
                        return
                    }
                    const submit = e.key === 'Enter' && (!coarsePointer.matches || e.ctrlKey)
                    if (commands.keyDown(e, submit)) {
                        e.preventDefault()
                        e.stopPropagation()
                    } else if (e.key === 'Tab' && suggestionShown) {
                        e.preventDefault()
                        takeSuggestion()
                    } else if (submit) {
                        e.preventDefault()
                        send()
                    }
                }}
            />
            <Div className="composer__footer">
                <Button className="composer__icon-button" onClicked={() => fileInputRef.current?.click()}
                        disabled={dropDisabled}>
                    <AttachmentIcon width={20} height={20}/>
                </Button>
                <Div className="composer__hint">
                    {voice.state === 'listening'
                        ? <Label variant="secondary" text="Listening… [Esc] Cancel"/>
                        : <>
                            <Label variant="secondary" text={`${coarsePointer.matches ? '[Ctrl+Enter]' : '[Enter]'} ${commands.active ? 'Run' : 'Send'}`}/>
                            {suggestionShown ? (
                                // The second line says how to take the suggestion while there is one; a tap does it where there is no Tab
                                <Div className="composer__suggest" onClick={takeSuggestion}>
                                    <Label variant="secondary" text="[Tab] Use suggestion"/>
                                </Div>
                            ) : <Label variant="secondary" text={coarsePointer.matches ? '[Enter] Newline' : '[Shift+Enter] Newline'}/>}
                        </>}
                </Div>
                <Div className="composer__controls">
                    {onModelPicked ? (
                        <ModelMenu current={modelChoice ?? null} onPick={onModelPicked} onUseDefault={onUseDefault} defaultChoice={defaultChoice}
                                   thinking={thinking} onThinking={chooseThinking}
                                   defaultLevel={defaultLevel} onDefaultLevel={chooseDefault}
                                   onTools={onTools} toolsCustom={toolsCustom} disabled={blocked}/>
                    ) : null}
                    <MicrophoneButton state={voice.state} level={voice.level} unavailable={voiceHintNow != null} disabled={blocked || commands.busy} onClicked={onMicrophone}/>
                    <Button className="composer__send" text={commands.active ? 'Run' : 'Send'} onClicked={send} disabled={blocked || commands.busy || !canSend}/>
                </Div>
            </Div>
            <VoiceHintPopup hint={voiceHint} isOwner={user?.role === 'owner'} httpsAddress={httpsAddress} onClose={() => setVoiceHint(null)}/>
        </Div>
        </>
    )
};
