import {useEffect, useRef, useState} from 'react'
import type {SelectProps, ThemedProps} from './types'

const PANEL_MAX_HEIGHT = 240
const PANEL_MARGIN = 4

/** The vertical span the panel can show in: the window, narrowed by the nearest ancestor that
 * clips or scrolls (a dialog's body), since a panel past that edge is cut off however much room
 * the window has */
const visibleSpan = (el: HTMLElement): { top: number; bottom: number } => {
    let top = 0
    let bottom = window.innerHeight
    for (let parent = el.parentElement; parent; parent = parent.parentElement) {
        const overflowY = getComputedStyle(parent).overflowY
        if (overflowY === 'visible') continue
        const rect = parent.getBoundingClientRect()
        top = Math.max(top, rect.top)
        bottom = Math.min(bottom, rect.bottom)
    }
    return {top, bottom}
}

export const Select = ({
    style,
    className,
    variant = 'secondary',
    values,
    labelFor = value => value,
    disabled,
    selected,
    onChosen
}: ThemedProps<SelectProps>) => {
    const [open, setOpen] = useState(false)
    const [direction, setDirection] = useState<'up' | 'down'>('down')
    const rootRef = useRef<HTMLDivElement>(null)

    useEffect(() => {
        if (!open) return

        function onPointerDown(e: PointerEvent) {
            if (!rootRef.current?.contains(e.target as Node)) setOpen(false)
        }

        // In the capture phase, and stopped there: Escape closes the open list and nothing else, where the page's
        // own key handling (on the document too, later) would otherwise also take it as "back"
        function onKeyDown(e: KeyboardEvent) {
            if (e.key !== 'Escape') return
            e.stopPropagation()
            setOpen(false)
        }

        document.addEventListener('pointerdown', onPointerDown)
        document.addEventListener('keydown', onKeyDown, true)
        return () => {
            document.removeEventListener('pointerdown', onPointerDown)
            document.removeEventListener('keydown', onKeyDown, true)
        }
    }, [open])

    const toggleOpen = () => {
        if (open) {
            setOpen(false)
            return
        }

        const rect = rootRef.current?.getBoundingClientRect()
        if (rect) {
            const span = visibleSpan(rootRef.current as HTMLElement)
            const spaceBelow = span.bottom - rect.bottom
            const spaceAbove = rect.top - span.top
            const fitsBelow = spaceBelow >= PANEL_MAX_HEIGHT + PANEL_MARGIN
            setDirection(!fitsBelow && spaceAbove > spaceBelow ? 'up' : 'down')
        }
        setOpen(true)
    }

    return (
        <div ref={rootRef} style={style} className={className} data-variant={variant} data-select>
            <button
                type="button"
                disabled={disabled}
                data-select-trigger
                aria-haspopup="listbox"
                aria-expanded={open}
                onClick={toggleOpen}
            >
                {selected == null ? '' : labelFor(selected)}
                {/* Every option, stacked and hidden, so the trigger is as wide as the widest one: choosing a value never resizes it, and the list below never cuts an option off */}
                <span data-select-sizer aria-hidden="true">
                    {values.map((value) => <span key={value}>{labelFor(value)}</span>)}
                </span>
            </button>
            {open && (
                <ul data-select-panel data-direction={direction} role="listbox">
                    {values.map((value) => (
                        <li
                            key={value}
                            role="option"
                            aria-selected={value === selected}
                            data-select-option
                            // Capture, and stopped there: the list usually sits inside a <label>, and a click that
                            // reaches the label is sent to the trigger as well, which opens the list again
                            onClickCapture={(event) => {
                                event.preventDefault()
                                event.stopPropagation()
                                onChosen(value)
                                setOpen(false)
                            }}
                        >
                            {labelFor(value)}
                        </li>
                    ))}
                </ul>
            )}
        </div>
    )
};
