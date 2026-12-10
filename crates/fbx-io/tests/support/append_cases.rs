use rand::Rng;

use super::mainnet_launch;

const APPEND_GENERATION: &str = "10000000000000000000000000000000";
const ZERO_GENERATION: &str = "00000000000000000000000000000000";
const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone)]
pub(super) struct AppendHead {
    pub(super) seq: u64,
    pub(super) generation: String,
    pub(super) hash: String,
    pub(super) format: u8,
}

impl AppendHead {
    pub(super) fn empty() -> Self {
        Self {
            seq: 0,
            generation: APPEND_GENERATION.to_owned(),
            hash: ZERO_HASH.to_owned(),
            format: 1,
        }
    }

    pub(super) fn line(&self, kind: &str, body: &str, generation: &str, format: u8) -> String {
        let seq = self.seq + 1;
        let prev = &self.hash;
        format!(
            r#"{{"account":null,"body":{body},"fmt":{format},"gen":"{generation}","kind":"{kind}","prev":"{prev}","seq":{seq},"time":"2026-11-05T00:00:00.000000Z"}}"#
        )
    }

    pub(super) fn extend(&mut self, line: &str, generation: &str, format: u8) {
        use sha2::{Digest, Sha256};
        self.seq += 1;
        generation.clone_into(&mut self.generation);
        self.hash =
            fbx_journal::RecordHash::from_bytes(Sha256::digest(line.as_bytes()).into()).to_string();
        self.format = format;
    }

    pub(super) fn push(&mut self, kind: &str, body: &str) -> String {
        let generation = self.generation.clone();
        let line = self.line(kind, body, &generation, self.format);
        self.extend(&line, &generation, self.format);
        line
    }

    pub(super) fn transition(
        &self,
        kind: &str,
        generation: &str,
        format: u8,
        rails: &str,
    ) -> String {
        let body = format!(
            r#"{{"parent_gen":"{}","parent_hash":"{}","parent_seq":{}{} }}"#,
            self.generation, self.hash, self.seq, rails
        );
        self.line(kind, &body, generation, format)
    }
}

pub(super) fn append_fixtures() -> Vec<serde_json::Value> {
    [
        include_str!("../../../fbx-journal/tests/record_lines.json"),
        include_str!("../../../fbx-journal/tests/record_lines_faucet.json"),
        include_str!("../../../fbx-journal/tests/record_lines_format2.json"),
        include_str!("../../../fbx-journal/tests/record_lines_mainnet.json"),
        include_str!("../../../fbx-journal/tests/record_lines_pilot_eth.json"),
    ]
    .into_iter()
    .flat_map(|file| {
        let v: serde_json::Value = serde_json::from_str(file).expect("vector file");
        let journals: Vec<&serde_json::Value> = match v.as_array() {
            Some(_) => vec![&v],
            None => v["journals"]
                .as_array()
                .expect("journals")
                .iter()
                .map(|journal| &journal["lines"])
                .collect(),
        };
        journals
            .into_iter()
            .flat_map(|journal| journal.as_array().expect("lines"))
            .map(|row| serde_json::from_str(row["line"].as_str().expect("line")).expect("vector"))
            .collect::<Vec<_>>()
    })
    .collect()
}

const ENVELOPE_EDITS: &[(&str, &str)] = &[
    (r#""account":null,"#, ""),
    (r#""body":{},"#, ""),
    (r#""fmt":1,"#, ""),
    (r#""kind":"clock_sample","#, ""),
    (r#","time":"2026-11-05T00:00:00.000000Z""#, ""),
    (r#""body":{}"#, r#""body":{},"seq":"2","body":{}"#),
    (r#""account":null,"#, r#""unlisted":null,"account":null,"#),
    (r#""account":null,"body":{}"#, r#""body":{},"account":null"#),
    (r#""body":{}"#, r#""body":{},"fmt":1,"body":{}"#),
    (r#""body":{}"#, r#""body":{},"seq":8,"body":{}"#),
    (r#""body":{}"#, r#""body":{},"prev":"wrong","body":{}"#),
    (r#""body":{}"#, r#""body":{},"gen":"bad","body":{}"#),
    (r#""body":{}"#, r#""body":{},"time":"bad","body":{}"#),
    (r#""body":{}"#, r#""body":{},"account":"bad","body":{}"#),
    (r#""body":{}"#, r#""body":{},"kind":"bad","body":{}"#),
    (r#""body":{}"#, r#""body":{},"extra":1,"body":{}"#),
    (r#""body":{}"#, r#""body":{}, "account":null, "body":{}"#),
    (r#""body":{}"#, r#""body":{},"\u006bind":"bad","body":{}"#),
    (r#""body":{}"#, r#""body":{},"fmt":2.0,"fmt":1,"body":{}"#),
    (r#""body":{}"#, r#""body":{},"seq":1e100000,"body":{}"#),
    (r#""body":{}"#, r#""body" : {}"#),
    (r#""body":{}"#, r#""body":[]"#),
    (r#""body":{}"#, r#""body":null"#),
    (r#""body":{}"#, r#""body":{"z": 1, "a": 2, "z": 3}"#),
    (
        r#""body":{}"#,
        r#""body":{"x":"\u0061","y":"\/","z":"a","s":"\\\"}{"}"#,
    ),
    (
        r#""body":{}"#,
        r#""body":{"x":"é😀","y":"\u00e9","z":"\ud83d\ude00"}"#,
    ),
    (r#""body":{}"#, r#""body":{"x":"\u0000"}"#),
    (r#""body":{}"#, r#""body":{"x":"\ud800"}"#),
    (
        r#""body":{}"#,
        r#""body":{"x":[1.0,1e3,-0,9007199254740992]}"#,
    ),
    (r#""body":{}"#, r#""body":{"x":01}"#),
    (r#""body":{}"#, "\"body\":{\n\"x\":\t3\r\n}"),
    (r#""account":null"#, r#""account":false"#),
    (r#""account":null"#, r#""account":"1234""#),
    (
        r#""account":null"#,
        r#""account":"FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF""#,
    ),
    (
        r#""account":null"#,
        r#""account":"00000000000000000000000000000000""#,
    ),
    (r#""fmt":1"#, r#""fmt":1.0"#),
    (r#""fmt":1"#, r#""fmt":"1""#),
    (r#""fmt":1"#, r#""fmt":2"#),
    (r#""fmt":1"#, r#""fmt":3"#),
    (r#""fmt":1"#, r#""fmt":0"#),
    (r#""fmt":1"#, r#""fmt":-0"#),
    (r#""fmt":1"#, r#""fmt":1e0"#),
    (r#""fmt":1"#, r#""fmt":true"#),
    (r#""seq":"#, r#""seq":0"#),
    (r#""seq":"#, r#""seq":-"#),
    (r#","time":"#, r#".0,"time":"#),
    (r#","time":"#, r#"e3,"time":"#),
    ("2026-11-05T00:00:00.000000Z", "2026-02-30T00:00:00.000000Z"),
    ("2026-11-05T00:00:00.000000Z", "2026-11-05T24:00:00.000000Z"),
    ("2026-11-05T00:00:00.000000Z", "2026-11-05T00:00:60.000000Z"),
    ("2026-11-05T00:00:00.000000Z", "1969-12-31T23:59:59.999999Z"),
    ("2026-11-05T00:00:00.000000Z", "1970-01-01T00:00:00.000000Z"),
    ("2026-11-05T00:00:00.000000Z", "2026-11-05T00:00:00Z"),
    ("2026-11-05T00:00:00.000000Z", "0000-01-01T00:00:00.000000Z"),
    ("2026-11-05T00:00:00.000000Z", "9999-12-31T23:59:59.999999Z"),
    ("clock_sample", "unknown_kind"),
    ("clock_sample", "Clock_sample"),
    ("clock_sample", "launch"),
    ("clock_sample", "deposit_address"),
    ("clock_sample", r"clock\u005fsample"),
];

fn replace_hex(line: &str, field: &str, value: &str) -> String {
    let key = format!("\"{field}\":\"");
    let (before, rest) = line.split_once(&key).expect("hex field");
    let (_, after) = rest.split_once('"').expect("hex field ends");
    format!("{before}{key}{value}\"{after}")
}

fn edited_append_line(line: String, n: usize, long: bool) -> Option<String> {
    if let Some(&(before, after)) = ENVELOPE_EDITS.get(n) {
        return Some(line.replacen(before, after, 1));
    }
    Some(match n - ENVELOPE_EDITS.len() {
        0 => return None,
        1 => "null".to_owned(),
        2 => "[]".to_owned(),
        3 => "false".to_owned(),
        4 => "\"str\"".to_owned(),
        5 => "{".to_owned(),
        6 => format!(" {line}"),
        7 => format!("{line} "),
        8 => format!("{line}\n"),
        9 => format!("{line}{{}}"),
        10 => format!("{line}\r\n{{}}"),
        11 => line.replacen(r#""prev":""#, r#""prev":"0"#, 1),
        12 => line.replacen(r#""gen":""#, r#""gen":"F"#, 1),
        13 => replace_hex(&line, "gen", ZERO_GENERATION),
        14 => {
            let (before, rest) = line.split_once(r#""seq":"#).expect("seq");
            let (_, after) = rest.split_once(',').expect("time");
            format!(r#"{before}"seq":9007199254740992,{after}"#)
        }
        15 => {
            let (before, rest) = line.split_once(r#""seq":"#).expect("seq");
            let (_, after) = rest.split_once(',').expect("time");
            format!(r#"{before}"seq":9007199254740991,{after}"#)
        }
        16 if long => line.replacen(
            r#""body":{}"#,
            &format!(r#""body":{{"x":"{}"}}"#, "a".repeat(1 << 20)),
            1,
        ),
        16 => line.replacen(r#""body":{}"#, r#""body":{"long":"text"}"#, 1),
        17 => line.replacen(
            r#""prev":""#,
            &format!(r#""prev":"{ZERO_HASH}","other":""#),
            1,
        ),
        18 => line.replacen(r#""body":{}"#, r#""body":{},"fmt":1.0,"body":{}"#, 1),
        19 => {
            let (before, rest) = line.split_once(r#""prev":"#).expect("prev");
            let (_, after) = rest.split_once(',').expect("seq");
            format!("{before}{after}")
        }
        20 => {
            let (before, rest) = line.split_once(r#""gen":"#).expect("gen");
            let (_, after) = rest.split_once(',').expect("kind");
            format!("{before}{after}")
        }
        21 => {
            let (before, rest) = line.split_once(r#""seq":"#).expect("seq");
            let (_, after) = rest.split_once(',').expect("time");
            format!("{before}{after}")
        }
        22 => line.replace(r#""time":"2026"#, r#""time":"２０２６"#),
        23 => replace_hex(&line, "prev", ZERO_HASH),
        _ => line,
    })
}

const RAIL_BODIES: &[&str] = &[
    "{}",
    r#"{"rails":null}"#,
    r#"{"rails":{}}"#,
    r#"{"rails":[]}"#,
    r#"{"rails":[null]}"#,
    r#"{"rails":[1]}"#,
    r#"{"rails":[{}]}"#,
    r#"{"rails":[{"rail":1}]}"#,
    r#"{"rails":[{"rail":"BTC/bitcoin"}]}"#,
    r#"{"rails":[{"rail":"ETH/ethereum"},{"rail":"faucet"}]}"#,
    r#"{"rails":[{"rail":"USDT/ethereum"}]}"#,
    r#"{"rails":[{"rail":"USDT/ethereum","token":"0xwrong"}]}"#,
    r#"{"rails":[{"rail":"USDT/ethereum","token":"0xdac17f958d2ee523a2206206994597c13d831ec7"}]}"#,
    r#"{"rails":[{"rail":"BTC/bitcoin"},{"rail":"ETH/ethereum"},{"rail":"USDT/ethereum","token":"0xdac17f958d2ee523a2206206994597c13d831ec7"}]}"#,
    r#"{"rails":[{"rail":"BTC/bitcoin"},{"rail":null}]}"#,
    r#"{"rails":[{"rail":"BTC/bitcoin","rail":"faucet"}]}"#,
];

fn transition_array(
    head: &AppendHead,
    shape: usize,
    variant: usize,
    generation: &str,
) -> Vec<Option<String>> {
    let mut head = head.clone();
    let (before, after) = [(0, 2), (1, 1), (2, 0)][shape % 3];
    let mut lines = Vec::new();
    for _ in 0..before {
        lines.push(Some(head.push("clock_sample", "{}")));
    }
    let upgrade = shape.is_multiple_of(2);
    let kind = if upgrade {
        "format_upgrade"
    } else {
        "region_loss_recovery"
    };
    let rails = if upgrade { r#","rails":[]"# } else { "" };
    let format = if upgrade { 2 } else { head.format };
    let valid = head.transition(kind, generation, format, rails);
    let line = match variant {
        15 if before > 0 => {
            lines[0] = Some("[]".to_owned());
            valid.replacen(kind, "unknown_kind", 1)
        }
        16 if after > 0 => {
            head.extend(&valid, generation, format);
            lines.push(Some(valid));
            lines.push(Some("[]".to_owned()));
            lines.push(Some(head.push("unknown_kind", "{}")));
            return lines;
        }
        17 | 21 => {
            head.extend(&valid, generation, format);
            lines.push(Some(valid));
            let intermediate = "30000000000000000000000000000000";
            let second = head.transition("region_loss_recovery", intermediate, format, "");
            head.extend(&second, intermediate, format);
            lines.push(Some(second));
            if variant == 17 {
                lines.push(Some(head.transition(
                    "region_loss_recovery",
                    generation,
                    format,
                    "",
                )));
            } else {
                lines.push(Some(head.push("clock_sample", "{}")));
            }
            return lines;
        }
        _ => edit_transition(&head, generation, format, valid, variant),
    };
    head.extend(&line, generation, format);
    lines.push(Some(line));
    for _ in 0..after {
        lines.push(Some(head.push("clock_sample", "{}")));
    }
    lines
}

fn edit_transition(
    head: &AppendHead,
    generation: &str,
    format: u8,
    valid: String,
    variant: usize,
) -> String {
    match variant {
        1 => valid.replacen(
            &format!(r#""parent_gen":"{}""#, head.generation),
            &format!(r#""parent_gen":"{APPEND_GENERATION}""#),
            1,
        ),
        2 => valid.replacen(
            &format!(r#""parent_hash":"{}""#, head.hash),
            &format!(r#""parent_hash":"{ZERO_HASH}""#),
            1,
        ),
        3 => valid.replacen(
            &format!(r#""parent_seq":{}"#, head.seq),
            r#""parent_seq":0"#,
            1,
        ),
        4 => valid.replacen(
            &format!(r#""parent_seq":{}"#, head.seq),
            &format!(r#""parent_seq":"{}""#, head.seq),
            1,
        ),
        5 => valid.replacen(
            &format!(r#""parent_seq":{}"#, head.seq),
            &format!(r#""parent_seq":{}.0"#, head.seq),
            1,
        ),
        6 => valid.replacen(
            &format!(r#""parent_seq":{}"#, head.seq),
            &format!(r#""parent_seq":{}e0"#, head.seq),
            1,
        ),
        7 => valid.replacen(
            &format!(r#""parent_seq":{}"#, head.seq),
            r#""parent_seq":9223372036854775808"#,
            1,
        ),
        8 => valid.replacen(
            &format!(r#""gen":"{generation}""#),
            &format!(r#""gen":"{}""#, head.generation),
            1,
        ),
        9 => valid.replacen(
            &format!(r#""gen":"{generation}""#),
            &format!(r#""gen":"{APPEND_GENERATION}""#),
            1,
        ),
        10 => valid.replacen(
            &format!(r#""fmt":{format}"#),
            &format!(r#""fmt":{}"#, 3 - format),
            1,
        ),
        11 => valid.replacen(
            r#""account":null"#,
            r#""account":"00000000000000000000000000000000""#,
            1,
        ),
        12 => valid.replacen(r#""rails":[]"#, r#""rails":[{"rail":"BTC/bitcoin"}]"#, 1),
        13 => valid.replacen(r#""rails":[]"#, r#""rails":[{"rail":null}]"#, 1),
        14 => valid.replacen(r#""rails":[]"#, r#""rails":{}"#, 1),
        18 => valid.replacen("parent_gen", "absent_gen", 1),
        19 => valid.replacen("parent_hash", "absent_hash", 1),
        20 => valid.replacen("parent_seq", "absent_seq", 1),
        22 => valid.replacen(
            &format!(r#""parent_gen":"{}""#, head.generation),
            &format!(r#""parent_gen":{}"#, head.generation),
            1,
        ),
        23 => valid.replacen(
            &format!(r#""parent_seq":{}"#, head.seq),
            r#""parent_seq":null"#,
            1,
        ),
        _ => valid,
    }
}

fn empty_journal_array(mut head: AppendHead, slot: usize, generation: &str) -> Vec<Option<String>> {
    let body = RAIL_BODIES[(slot / 2) % RAIL_BODIES.len()];
    let format = u8::try_from(slot % 2 + 1).expect("format");
    let kind = match (slot / (2 * RAIL_BODIES.len())) % 5 {
        1 => "clock_sample",
        2 => "format_upgrade",
        3 => "region_loss_recovery",
        _ => "launch",
    };
    let body = if slot.is_multiple_of(19) {
        mainnet_launch()["body"].to_string()
    } else {
        body.to_owned()
    };
    let line = head.line(kind, &body, generation, format);
    head.extend(&line, generation, format);
    match slot % 13 {
        1 => vec![Some(line.replacen(r#""seq":1"#, r#""seq":2"#, 1))],
        2 => vec![Some(line.replacen(ZERO_HASH, &"1".repeat(64), 1))],
        3 => vec![Some(line.replacen(
            r#""account":null"#,
            r#""account":"00000000000000000000000000000000""#,
            1,
        ))],
        _ => vec![Some(line), Some(head.push("book_listed", "{}"))],
    }
}

pub(super) fn generated_append_array(
    slot: usize,
    base: &AppendHead,
    fixtures: &[serde_json::Value],
    kinds: &[String],
    rng: &mut rand::rngs::StdRng,
) -> Option<Vec<Option<String>>> {
    let mut head = base.clone();
    let generation = format!("{:032x}", rng.random::<u128>());
    if head.seq >= 9_007_199_254_740_990 {
        return Some(
            (0..=slot % 3)
                .map(|_| Some(head.push("clock_sample", "{}")))
                .collect(),
        );
    }
    if head.seq == 0 {
        return Some(empty_journal_array(head, slot, &generation));
    }
    match slot % 10 {
        0 | 1 => {
            let line = head.push("clock_sample", "{}");
            let edit = (slot / 10 * 2 + slot % 10) % (ENVELOPE_EDITS.len() + 24);
            let line = edited_append_line(line, edit, slot < 700);
            if let Some(line) = &line {
                head = base.clone();
                head.extend(line, &base.generation, base.format);
            }
            Some(vec![line, Some(head.push("clock_sample", "{}"))])
        }
        2..=4 => Some(transition_array(
            base,
            slot / 10 % 6,
            (slot / 60 * 3 + slot % 10 - 2) % 24,
            &generation,
        )),
        5 => {
            let kind = &kinds[(slot / 10) % kinds.len()];
            let body = fixtures
                .iter()
                .find(|v| v["kind"] == kind.as_str())
                .map_or_else(|| "{}".to_owned(), |v| v["body"].to_string());
            Some(vec![Some(head.push(kind, &body))])
        }
        6 | 7 => {
            let mut lines = Vec::new();
            for _ in 0..rng.random_range(2..=5) {
                let v = &fixtures[rng.random_range(0..fixtures.len())];
                let kind = v["kind"].as_str().expect("kind");
                let line = head
                    .line(kind, &v["body"].to_string(), &base.generation, base.format)
                    .replacen(
                        r#""account":null"#,
                        &format!(r#""account":{}"#, v["account"]),
                        1,
                    );
                head.extend(&line, &base.generation, base.format);
                lines.push(Some(line));
            }
            Some(lines)
        }
        8 => match (slot / 10) % 7 {
            0 => None,
            1 => Some(Vec::new()),
            2 => Some(vec![None]),
            3 => Some(vec![Some("[]".to_owned()), Some("{".to_owned())]),
            4 => Some(vec![Some("{".to_owned()), Some("[]".to_owned())]),
            5 => Some(vec![
                Some(head.line("clock_sample", "{}", &generation, head.format)),
                Some("[".to_owned()),
            ]),
            _ => Some(vec![Some(head.push("clock_sample", "{}")), None]),
        },
        _ => {
            let good = head.push("clock_sample", "{}");
            let mut with_gap = head.clone();
            let second = head.push("clock_sample", "{}");
            let third = head.push("clock_sample", "{}");
            Some(match slot / 10 % 7 {
                0 => vec![Some(second), Some(good), Some(third)],
                1 => vec![Some(good.clone()), Some(good), Some(third)],
                2 => vec![Some(good), Some(third)],
                3 => {
                    with_gap.seq += 1;
                    vec![Some(good), Some(with_gap.push("clock_sample", "{}"))]
                }
                4 => vec![Some(good), Some(replace_hex(&second, "prev", ZERO_HASH))],
                5 => vec![
                    Some(good),
                    Some(replace_hex(&second, "gen", ZERO_GENERATION)),
                ],
                _ => vec![Some(good), Some(second), Some(third)],
            })
        }
    }
}
