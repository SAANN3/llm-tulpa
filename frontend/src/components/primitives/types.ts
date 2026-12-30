import type { CSSProperties, DragEvent, KeyboardEvent, MouseEvent, PointerEvent, ReactNode, Ref, UIEvent } from 'react'

// `variant` is forwarded as a `data-variant` attribute, not resolved to a color here — see
// THEMING.md for where variant colors may (and may not) be defined; getting that wrong causes
// silent collisions between themes.
export interface OverrideThemeParams {
  style?: CSSProperties
  className?: string
  variant?: 'primary' | 'secondary' | 'tertiary'
}

export type ThemedProps<T> = T & OverrideThemeParams

export interface DivProps {
  children?: ReactNode
  onClick?: (e: MouseEvent<HTMLDivElement>) => void
  onContextMenu?: (e: MouseEvent<HTMLDivElement>) => void
  onMouseDown?: (e: MouseEvent<HTMLDivElement>) => void
  onHover?: (hovering: boolean) => void
  onScroll?: (e: UIEvent<HTMLDivElement>) => void
  onDragOver?: (e: DragEvent<HTMLDivElement>) => void
  onDragEnter?: (e: DragEvent<HTMLDivElement>) => void
  onDragLeave?: (e: DragEvent<HTMLDivElement>) => void
  onDrop?: (e: DragEvent<HTMLDivElement>) => void
}

export interface LabelProps {
  text?: string
  children?: ReactNode
}

export interface ButtonProps {
  text?: string
  onClicked: (event: MouseEvent<HTMLButtonElement>) => void
  onPointerDown?: (event: PointerEvent<HTMLButtonElement>) => void
  children?: ReactNode
  disabled?: boolean
  title?: string
}

export interface InputProps {
  disabled?: boolean
  inputRef?: Ref<HTMLInputElement>
  text: string
  onChanged: (text: string) => void
  placeholder?: string
  type?: 'text' | 'password' | 'number' | 'time'
  autoFocus?: boolean
  onHovered?: (hovering: boolean) => void
  onKeyDown?: (e: KeyboardEvent<HTMLInputElement>) => void
  /** When the field loses the focus: the moment to save what was typed */
  onBlur?: () => void
}

export interface TextFieldProps {
  readOnly?: boolean
  text: string
  onChanged: (text: string) => void
  placeholder?: string
  disabled?: boolean
  onHovered?: (hovering: boolean) => void
  onKeyDown?: (e: KeyboardEvent<HTMLTextAreaElement>) => void
}

export interface SelectProps {
  readonly values: string[]
  labelFor?: (value: string) => string
  disabled?: boolean
  selected?: string
  onChosen: (value: string) => void
}

export interface RadioButtonProps {
  name?: string
  value: string
  checked: boolean
  onChanged: (value: string) => void
}

export interface ChoiceGroupProps {
  /** `help`, when given, is a line under the option's label saying what it means; the cells then share the width */
  options: { value: string; label: string; help?: string }[]
  chosen: string
  onChosen: (value: string) => void
  /** What the choice is about, for a screen reader */
  label?: string
}

export interface CheckboxProps {
  toggled: boolean
  onToggled: (toggled: boolean) => void
  name?: string
}

export interface ToggleSwitchProps {
  toggled: boolean
  onToggled: (toggled: boolean) => void
  disabled?: boolean
}

export interface SliderProps {
  value: number
  onChanged: (value: number) => void
  min: number
  max: number
  step?: number
  disabled?: boolean
}

export interface LinkProps {
  /** The in-app address it opens */
  to: string
  children?: ReactNode
  title?: string
  onContextMenu?: (e: MouseEvent<HTMLAnchorElement>) => void
}
