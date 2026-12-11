// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic control-rate expression baking.
//!
//! This is the native safety core used for tests and for offline previews. The
//! browser QuickJS worker can evaluate the same source later; the contract is
//! that only the baked `(tick, value)` pairs reach the audio/render paths.

use std::f64::consts::{E, PI};

const PPQ: u32 = 960;

/// Maximum expression source length accepted before parsing.
pub const MAX_EXPRESSION_BYTES: usize = 4_096;
/// Maximum number of baked points to avoid unbounded allocations.
pub const MAX_BAKE_POINTS: usize = 1_000_000;
/// Control-rate default: 120 ticks (one 32nd note at 960 PPQ).
pub const DEFAULT_BAKE_STEP: u64 = 120;

/// Parser/evaluator error with a stable, user-facing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprError {
    pub message: String,
}

impl std::fmt::Display for ExprError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ExprError {}

fn err(message: impl Into<String>) -> ExprError {
    ExprError {
        message: message.into(),
    }
}

/// Context available to an expression at bake time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BakeContext {
    pub start_tick: u64,
    pub end_tick: u64,
    pub step: u64,
    pub ppq: u32,
    pub bpm: f64,
}

impl Default for BakeContext {
    fn default() -> Self {
        Self {
            start_tick: 0,
            end_tick: PPQ as u64 * 4,
            step: DEFAULT_BAKE_STEP,
            ppq: PPQ,
            bpm: 120.0,
        }
    }
}

impl BakeContext {
    #[must_use]
    pub fn new(start_tick: u64, end_tick: u64, step: u64) -> Self {
        Self {
            start_tick,
            end_tick,
            step,
            ..Self::default()
        }
    }

    fn ticks_per_second(self) -> f64 {
        self.bpm.max(1.0) * f64::from(self.ppq.max(1)) / 60.0
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Number(f64),
    Variable(String),
    Negate(Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
}

impl BinaryOp {
    fn precedence(self) -> u8 {
        match self {
            Self::Add | Self::Sub => 1,
            Self::Mul | Self::Div | Self::Rem => 2,
            Self::Pow => 3,
        }
    }

    fn is_right_associative(self) -> bool {
        self == Self::Pow
    }

    fn apply(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Add => left + right,
            Self::Sub => left - right,
            Self::Mul => left * right,
            Self::Div => left / right,
            Self::Rem => left % right,
            Self::Pow => left.powf(right),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Comma,
}

fn lex(source: &str) -> Result<Vec<Token>, ExprError> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte.is_ascii_digit() || byte == b'.' {
            let start = index;
            let mut dot = byte == b'.';
            index += 1;
            while index < bytes.len() {
                let next = bytes[index];
                if next.is_ascii_digit() {
                    index += 1;
                } else if next == b'.' && !dot {
                    dot = true;
                    index += 1;
                } else {
                    break;
                }
            }
            let text = &source[start..index];
            let value = text
                .parse::<f64>()
                .map_err(|_| err(format!("invalid number: {text}")))?;
            tokens.push(Token::Number(value));
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            tokens.push(Token::Ident(source[start..index].to_string()));
            continue;
        }
        let token = match byte {
            b'+' => Token::Plus,
            b'-' => Token::Minus,
            b'*' => Token::Star,
            b'/' => Token::Slash,
            b'%' => Token::Percent,
            b'^' => Token::Caret,
            b'(' => Token::LParen,
            b')' => Token::RParen,
            b',' => Token::Comma,
            _ => return Err(err(format!("unexpected character: {}", char::from(byte)))),
        };
        tokens.push(token);
        index += 1;
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn parse(source: &str) -> Result<Expr, ExprError> {
        if source.len() > MAX_EXPRESSION_BYTES {
            return Err(err(format!(
                "expression exceeds {MAX_EXPRESSION_BYTES} bytes"
            )));
        }
        let tokens = lex(source)?;
        if tokens.is_empty() {
            return Err(err("empty expression"));
        }
        let mut parser = Self { tokens, index: 0 };
        let expression = parser.parse_binary(0)?;
        if parser.index != parser.tokens.len() {
            return Err(err("trailing tokens"));
        }
        Ok(expression)
    }

    fn parse_binary(&mut self, min_precedence: u8) -> Result<Expr, ExprError> {
        let mut left = self.parse_unary()?;
        while let Some(operator) = self.peek_binary() {
            let precedence = operator.precedence();
            if precedence < min_precedence {
                break;
            }
            self.index += 1;
            let next_min = if operator.is_right_associative() {
                precedence
            } else {
                precedence + 1
            };
            let right = self.parse_binary(next_min)?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn peek_binary(&self) -> Option<BinaryOp> {
        match self.tokens.get(self.index) {
            Some(Token::Plus) => Some(BinaryOp::Add),
            Some(Token::Minus) => Some(BinaryOp::Sub),
            Some(Token::Star) => Some(BinaryOp::Mul),
            Some(Token::Slash) => Some(BinaryOp::Div),
            Some(Token::Percent) => Some(BinaryOp::Rem),
            Some(Token::Caret) => Some(BinaryOp::Pow),
            _ => None,
        }
    }

    fn parse_unary(&mut self) -> Result<Expr, ExprError> {
        match self.tokens.get(self.index) {
            Some(Token::Plus) => {
                self.index += 1;
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.index += 1;
                Ok(Expr::Negate(Box::new(self.parse_unary()?)))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, ExprError> {
        let token = self
            .tokens
            .get(self.index)
            .cloned()
            .ok_or_else(|| err("unexpected end of expression"))?;
        self.index += 1;
        match token {
            Token::Number(value) => Ok(Expr::Number(value)),
            Token::Ident(name) => {
                if matches!(self.tokens.get(self.index), Some(Token::LParen)) {
                    self.index += 1;
                    let mut args = Vec::new();
                    if !matches!(self.tokens.get(self.index), Some(Token::RParen)) {
                        loop {
                            args.push(self.parse_binary(0)?);
                            match self.tokens.get(self.index) {
                                Some(Token::Comma) => self.index += 1,
                                Some(Token::RParen) => break,
                                _ => return Err(err("expected ',' or ')' after argument")),
                            }
                        }
                    }
                    if !matches!(self.tokens.get(self.index), Some(Token::RParen)) {
                        return Err(err("expected ')' after arguments"));
                    }
                    self.index += 1;
                    if !is_supported_function(&name) {
                        return Err(err(format!("unknown function: {name}")));
                    }
                    Ok(Expr::Call(name, args))
                } else {
                    if !is_supported_variable(&name) {
                        return Err(err(format!("unknown variable: {name}")));
                    }
                    Ok(Expr::Variable(name))
                }
            }
            Token::LParen => {
                let expression = self.parse_binary(0)?;
                if !matches!(self.tokens.get(self.index), Some(Token::RParen)) {
                    return Err(err("expected ')'"));
                }
                self.index += 1;
                Ok(expression)
            }
            _ => Err(err("expected number, identifier or '('")),
        }
    }
}

fn is_supported_variable(name: &str) -> bool {
    matches!(name, "tick" | "beat" | "time" | "ppq" | "bpm" | "pi" | "e")
}

fn is_supported_function(name: &str) -> bool {
    matches!(
        name,
        "sin"
            | "cos"
            | "tan"
            | "abs"
            | "min"
            | "max"
            | "clamp"
            | "floor"
            | "ceil"
            | "round"
            | "sqrt"
            | "pow"
            | "exp"
            | "log"
            | "sign"
    )
}

fn variable(name: &str, tick: u64, context: BakeContext) -> Result<f64, ExprError> {
    match name {
        "tick" => Ok(tick as f64),
        "beat" => Ok(tick as f64 / f64::from(context.ppq.max(1))),
        "time" => Ok(tick as f64 / context.ticks_per_second()),
        "ppq" => Ok(f64::from(context.ppq)),
        "bpm" => Ok(context.bpm),
        "pi" => Ok(PI),
        "e" => Ok(E),
        _ => Err(err(format!("unknown variable: {name}"))),
    }
}

fn evaluate(expr: &Expr, tick: u64, context: BakeContext) -> Result<f64, ExprError> {
    match expr {
        Expr::Number(value) => Ok(*value),
        Expr::Variable(name) => variable(name, tick, context),
        Expr::Negate(inner) => Ok(-evaluate(inner, tick, context)?),
        Expr::Binary(operator, left, right) => {
            let left = evaluate(left, tick, context)?;
            let right = evaluate(right, tick, context)?;
            Ok(operator.apply(left, right))
        }
        Expr::Call(name, args) => {
            let values = args
                .iter()
                .map(|arg| evaluate(arg, tick, context))
                .collect::<Result<Vec<_>, _>>()?;
            call(name, &values)
        }
    }
}

fn call(name: &str, args: &[f64]) -> Result<f64, ExprError> {
    let one = |index: usize| {
        args.get(index)
            .copied()
            .ok_or_else(|| err(format!("{name} expects an argument")))
    };
    match name {
        "sin" => Ok(one(0)?.sin()),
        "cos" => Ok(one(0)?.cos()),
        "tan" => Ok(one(0)?.tan()),
        "abs" => Ok(one(0)?.abs()),
        "floor" => Ok(one(0)?.floor()),
        "ceil" => Ok(one(0)?.ceil()),
        "round" => Ok(one(0)?.round()),
        "sqrt" => Ok(one(0)?.sqrt()),
        "exp" => Ok(one(0)?.exp()),
        "log" => Ok(one(0)?.ln()),
        "sign" => Ok(one(0)?.signum()),
        "min" => Ok(args.iter().copied().fold(f64::INFINITY, f64::min)),
        "max" => Ok(args.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
        "pow" => Ok(one(0)?.powf(one(1)?)),
        "clamp" => {
            let value = one(0)?;
            let low = one(1)?;
            let high = one(2)?;
            Ok(value.clamp(low.min(high), high.max(low)))
        }
        _ => Err(err(format!("unknown function: {name}"))),
    }
}

/// Parsed expression that can be baked repeatedly without re-parsing.
#[derive(Debug, Clone)]
pub struct ParsedExpression {
    source: String,
    expr: Expr,
}

impl ParsedExpression {
    pub fn parse(source: &str) -> Result<Self, ExprError> {
        Ok(Self {
            source: source.to_string(),
            expr: Parser::parse(source)?,
        })
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Evaluates at one tick. Non-finite results are rejected at the bake
    /// boundary so audio/render code never sees NaN or infinity.
    pub fn eval(&self, tick: u64, context: BakeContext) -> Result<f64, ExprError> {
        let value = evaluate(&self.expr, tick, context)?;
        if value.is_finite() {
            Ok(value)
        } else {
            Err(err(format!(
                "expression produced a non-finite value at tick {tick}"
            )))
        }
    }

    /// Bakes control-rate points in `[start_tick, end_tick)`.
    pub fn bake(&self, context: BakeContext) -> Result<Vec<(u64, f32)>, ExprError> {
        if context.step == 0 || context.start_tick >= context.end_tick {
            return Ok(Vec::new());
        }
        let points = (context.end_tick - context.start_tick).div_ceil(context.step);
        let points = usize::try_from(points).unwrap_or(usize::MAX);
        if points > MAX_BAKE_POINTS {
            return Err(err(format!(
                "bake produces {points} points, maximum is {MAX_BAKE_POINTS}"
            )));
        }
        let mut output = Vec::with_capacity(points);
        let mut tick = context.start_tick;
        while tick < context.end_tick {
            let value = self.eval(tick, context)?;
            output.push((tick, value as f32));
            tick = tick.saturating_add(context.step);
        }
        Ok(output)
    }
}

/// One-shot parse + bake.
pub fn bake(source: &str, context: BakeContext) -> Result<Vec<(u64, f32)>, ExprError> {
    ParsedExpression::parse(source)?.bake(context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_arithmetic_and_precedence() {
        let context = BakeContext::default();
        let expression = ParsedExpression::parse("1 + 2 * 3 ^ 2").unwrap();
        assert!((expression.eval(0, context).unwrap() - 19.0).abs() < 1e-9);
        let expression = ParsedExpression::parse("-(1 + 2) * 3").unwrap();
        assert!((expression.eval(0, context).unwrap() + 9.0).abs() < 1e-9);
    }

    #[test]
    fn exposes_tick_beat_time_and_constants() {
        let context = BakeContext::new(0, 1_920, 480);
        let expression = ParsedExpression::parse("tick + beat + ppq / 960 + pi").unwrap();
        let value = expression.eval(960, context).unwrap();
        assert!((value - (960.0 + 1.0 + 1.0 + PI)).abs() < 1e-9);
        let time = ParsedExpression::parse("time")
            .unwrap()
            .eval(960, context)
            .unwrap();
        assert!((time - 0.5).abs() < 1e-9);
    }

    #[test]
    fn supports_functions_and_clamp() {
        let context = BakeContext::default();
        let expression = ParsedExpression::parse("clamp(sin(pi / 2) * 2, 0, 1)").unwrap();
        assert!((expression.eval(0, context).unwrap() - 1.0).abs() < 1e-9);
        let expression = ParsedExpression::parse("min(4, 2, 8) + max(1, 3)").unwrap();
        assert!((expression.eval(0, context).unwrap() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn bake_is_bounded_and_rejects_invalid_sources() {
        let context = BakeContext::new(0, 960, 120);
        let baked = bake("tick / 960", context).unwrap();
        assert_eq!(baked.len(), 8);
        assert_eq!(baked.first().unwrap().0, 0);
        assert_eq!(baked.last().unwrap().0, 840);
        assert!(bake("1 / 0", context).is_err());
        assert!(ParsedExpression::parse("unknown(1)").is_err());
        assert!(ParsedExpression::parse("1 +").is_err());
        assert!(ParsedExpression::parse("tick,").is_err());
        assert!(bake("tick", BakeContext::new(0, 1_000_001, 1)).is_err());
    }
}
