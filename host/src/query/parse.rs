//! Parse query operators into postorder instructions. A label is an operand,
//! even when its spelling contains a dash or plus sign.
use super::*;

pub(super) enum Op {
    Input,
    Set(usize),
    Union,
    Except,
    Intersect,
    Filter(Field, regex::Regex),
    Deps(usize),
    Reverse(usize),
    Paths(bool),
    Labels(String),
}
pub(super) enum Field {
    Kind,
    Label,
    Attr(String),
}

struct Parser<'a> {
    tokens: VecDeque<&'a str>,
    query: &'a mut Query,
}

fn tokenize(mut text: &str) -> Result<VecDeque<&str>> {
    let mut tokens = VecDeque::new();
    while !text.trim_start().is_empty() {
        text = text.trim_start();
        let c = text.chars().next().unwrap();
        let len = match c {
            '(' | ')' | ',' => 1,
            '"' | '\'' => {
                let mut escaped = false;
                let end = text[1..]
                    .find(|ch| {
                        let close = ch == c && !escaped;
                        escaped = !escaped && ch == '\\';
                        close
                    })
                    .context("unterminated query string")?;
                end + 2
            }
            _ => text
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '(' | ')' | ','))
                .unwrap_or(text.len()),
        };
        tokens.push_back(&text[..len]);
        text = &text[len..];
    }
    Ok(tokens)
}

impl<'a> Parser<'a> {
    fn take(&mut self, token: &str) -> bool {
        if self.tokens.front().copied() == Some(token) {
            self.tokens.pop_front();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, token: &str) -> Result<()> {
        ensure!(self.take(token), "expected {token} in query");
        Ok(())
    }
    fn word(&mut self) -> Result<&'a str> {
        let v = self.tokens.pop_front().context("missing query argument")?;
        ensure!(
            !matches!(v, "(" | ")" | ","),
            "expected query argument, got {v}"
        );
        Ok(if v.starts_with(['"', '\'']) {
            &v[1..v.len() - 1]
        } else {
            v
        })
    }
    fn expr(&mut self, level: usize) -> Result<()> {
        ensure!(level < 128, "query nesting too deep");
        self.term(level)?;
        loop {
            let op = match self.tokens.front().copied() {
                Some("union" | "+") => Op::Union,
                Some("except" | "-") => Op::Except,
                Some("intersect" | "^") => Op::Intersect,
                _ => return Ok(()),
            };
            self.tokens.pop_front();
            self.term(level)?;
            self.query.ops.push(op);
        }
    }
    fn input(&mut self, spec: &str, tests: bool) -> Result<()> {
        ensure!(
            spec.starts_with("//") || spec.starts_with('@'),
            "expected a query label or pattern, got {spec}"
        );
        self.query.inputs.push((spec.to_owned(), tests));
        self.query.ops.push(Op::Input);
        Ok(())
    }
    fn term(&mut self, level: usize) -> Result<()> {
        if self.take("(") {
            self.expr(level + 1)?;
            return self.expect(")");
        }
        let name = self.word()?;
        if !self.take("(") {
            return self.input(name, false);
        }
        let op = match name {
            "tests" => {
                ensure!(self.query.command == "query", "tests() requires query");
                let target = self.word()?;
                self.input(target, true)?;
                return self.expect(")");
            }
            "set" => {
                let start = self.query.inputs.len();
                while !self.take(")") {
                    let target = self.word()?;
                    self.input(target, false)?;
                }
                self.query
                    .ops
                    .push(Op::Set(self.query.inputs.len() - start));
                return Ok(());
            }
            "kind" | "filter" | "attr" => {
                let field = match name {
                    "attr" => {
                        let attr = self.word()?;
                        self.expect(",")?;
                        Field::Attr(attr.into())
                    }
                    "kind" => Field::Kind,
                    _ => Field::Label,
                };
                let re = regex::Regex::new(self.word()?)?;
                self.expect(",")?;
                self.expr(level + 1)?;
                Op::Filter(field, re)
            }
            "labels" => {
                ensure!(
                    self.query.command != "aquery",
                    "labels requires a target graph"
                );
                let attr = self.word()?;
                self.expect(",")?;
                self.expr(level + 1)?;
                Op::Labels(attr.into())
            }
            "deps" | "rdeps" | "somepath" | "allpaths" => {
                self.expr(level + 1)?;
                if name != "deps" {
                    self.expect(",")?;
                    self.expr(level + 1)?;
                }
                if matches!(name, "somepath" | "allpaths") {
                    Op::Paths(name == "somepath")
                } else {
                    let depth = if self.take(",") {
                        self.word()?.parse()?
                    } else {
                        usize::MAX
                    };
                    if name == "deps" {
                        Op::Deps(depth)
                    } else {
                        Op::Reverse(depth)
                    }
                }
            }
            _ => bail!("unsupported query function {name}"),
        };
        self.expect(")")?;
        self.query.ops.push(op);
        Ok(())
    }
}

impl Query {
    pub fn parse(&mut self, expr: &str) -> Result<String> {
        ensure!(
            matches!(self.output.as_str(), "" | "label" | "label_kind" | "json"),
            "expected --output=label, label_kind or json"
        );
        let mut parser = Parser {
            tokens: tokenize(expr)?,
            query: self,
        };
        parser.expr(0)?;
        ensure!(
            parser.tokens.is_empty(),
            "unexpected query tokens {:?}",
            parser.tokens
        );
        if self.command == "aquery" {
            ensure!(self.inputs.len() == 1, "action query requires one root");
        }
        // The driver uses the first label to bootstrap repository resolution.
        Ok(self
            .inputs
            .first()
            .map_or_else(|| "//:all".to_owned(), |t| t.0.clone()))
    }
}
