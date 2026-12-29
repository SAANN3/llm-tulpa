use std::collections::HashSet;

use super::{Arguments, CommandDefinition};
use crate::{literal::Literal, tools::base::{EnumOption, PropertyInfo, PropertyType}};

impl CommandDefinition {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.split('.').any(|part| part.is_empty() || !part.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))) {
            return Err("invalid command name".into());
        }
        let mut names = HashSet::new();
        let mut optional = false;
        for param in &self.parameters {
            if param.name.trim().is_empty() || !names.insert(&param.name) {
                return Err("expected unique, nonempty parameter names".into());
            }
            if optional && param.required {
                return Err("required arguments must precede optional arguments".into());
            }
            optional = !param.required;
            param.property_type.check_options()?;
        }
        Ok(())
    }

    pub fn parse(&self, mut rest: &str) -> Result<Arguments, String> {
        let mut args = Arguments::new();
        for (index, param) in self.parameters.iter().enumerate() {
            rest = rest.trim_start();
            if rest.is_empty() { break; }
            let tail = index + 1 == self.parameters.len() && matches!(param.property_type, PropertyType::String);
            let word;
            (word, rest) = read_argument(rest, tail)?;
            let value = match param.property_type {
                PropertyType::String | PropertyType::Enum { .. } => Literal::String(word),
                _ => serde_json::from_str(&word).map_err(|_| format!("invalid value for '{}'", param.name))?,
            };
            args.insert(param.name.clone(), value);
        }
        if !rest.trim().is_empty() { return Err("too many arguments".into()); }
        Ok(args)
    }

    pub fn validate_arguments(&self, args: &mut Arguments) -> Result<(), String> {
        validate_fields(&self.parameters, args)
    }
}

fn validate_fields(fields: &[PropertyInfo], args: &mut Arguments) -> Result<(), String> {
    if let Some(key) = args.keys().find(|key| !fields.iter().any(|field| field.name == **key)) {
        return Err(format!("unknown argument '{key}'"));
    }
    for field in fields {
        if let Some(value) = args.get_mut(&field.name) {
            validate_value(&field.property_type, value).map_err(|e| format!("{}: {e}", field.name))?;
        } else if field.required {
            return Err(format!("missing argument '{}'", field.name));
        } else if let PropertyType::Enum { default: Some(default), .. } = &field.property_type {
            args.insert(field.name.clone(), Literal::String(default.clone()));
        }
    }
    Ok(())
}

fn validate_value(kind: &PropertyType, value: &mut Literal) -> Result<(), String> {
    match (kind, value) {
        (PropertyType::String, Literal::String(_))
        | (PropertyType::Integer | PropertyType::Number, Literal::Integer(_))
        | (PropertyType::Boolean, Literal::Boolean(_)) => Ok(()),
        (PropertyType::Number, Literal::Number(n)) if n.is_finite() => Ok(()),
        (PropertyType::Enum { options, .. }, Literal::String(s)) if EnumOption::accepts(options, s) => Ok(()),
        (PropertyType::Object { properties }, Literal::Object(obj)) => validate_fields(properties, obj),
        (PropertyType::Array { items }, Literal::Array(list)) => {
            for (index, item) in list.iter_mut().enumerate() {
                validate_value(items, item).map_err(|e| format!("[{index}]: {e}"))?;
            }
            Ok(())
        }
        _ => Err("value does not match the declared type or choices".into()),
    }
}

// Quotes group one argument. Only an unquoted final string consumes the rest of the line.
fn read_argument(input: &str, tail: bool) -> Result<(String, &str), String> {
    let quote = input.chars().next().filter(|c| matches!(c, '\'' | '"'));
    let mut chars = input.char_indices().peekable();
    if quote.is_some() { chars.next(); }
    let mut word = String::new();
    while let Some((i, c)) = chars.next() {
        if Some(c) == quote {
            let rest = &input[i + c.len_utf8()..];
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return Err("expected whitespace after closing quote".into());
            }
            return Ok((word, rest));
        }
        if quote.is_none() && !tail && c.is_whitespace() {
            return Ok((word, &input[i..]));
        }
        if c == '\\' && let Some((_, escaped)) = chars.next_if(|(_, next)| {
            *next == '\\' || Some(*next) == quote || (quote.is_none() && (next.is_whitespace() || matches!(next, '\'' | '"')))
        }) {
            word.push(escaped);
        } else {
            word.push(c);
        }
    }
    if quote.is_some() { return Err("unclosed quote".into()); }
    Ok((word, ""))
}
