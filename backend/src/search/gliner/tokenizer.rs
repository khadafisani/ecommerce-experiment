// Adapted from gliner25-rs 0.5.6 for a single entity schema.
// Copyright 2026 Dario Finardi. Published by Jugaad s.r.l.
// Licensed under Apache-2.0. See LICENSE and NOTICE in this directory.

use std::path::Path;

use anyhow::{Result, anyhow};
use regex::Regex;
use tokenizers::Tokenizer;

pub(super) struct SchemaTokenizer {
    tokenizer: Tokenizer,
    words: Regex,
}

pub(super) struct EncodedText {
    pub input_ids: Vec<i64>,
    pub word_positions: Vec<usize>,
    pub word_offsets: Vec<(usize, usize)>,
    pub query_positions: Vec<usize>,
}

impl SchemaTokenizer {
    pub(super) fn load(path: &Path) -> Result<Self> {
        let tokenizer = Tokenizer::from_file(path)
            .map_err(|error| anyhow!("could not read {}: {error}", path.display()))?;
        let words = Regex::new(
            r"(?xi)
            (?:https?://[^\s]+|www\.[^\s]+)
            |[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}
            |@[a-z0-9_]+
            |\w+(?:[-_]\w+)*
            |\S
        ",
        )?;
        Ok(Self { tokenizer, words })
    }

    pub(super) fn encode(
        &self,
        text: &str,
        prompt: &str,
        labels: &[(&str, &str)],
    ) -> Result<EncodedText> {
        let mut record = EncodedText {
            input_ids: Vec::new(),
            word_positions: Vec::new(),
            word_offsets: Vec::new(),
            query_positions: Vec::with_capacity(labels.len()),
        };

        // Encode each prompt piece independently without adding CLS or SEP.
        for piece in ["(", "[P]", prompt, "("] {
            self.append(piece, &mut record.input_ids)?;
        }
        for &(label, _) in labels {
            record.query_positions.push(record.input_ids.len());
            self.append("[E]", &mut record.input_ids)?;
            self.append(label, &mut record.input_ids)?;
        }
        for piece in [")", ")", "[SEP_TEXT]"] {
            self.append(piece, &mut record.input_ids)?;
        }

        // Preserve byte offsets in the original text when lowercasing words.
        for word in self.words.find_iter(text) {
            record.word_positions.push(record.input_ids.len());
            record.word_offsets.push((word.start(), word.end()));
            self.append(&word.as_str().to_lowercase(), &mut record.input_ids)?;
        }
        Ok(record)
    }

    fn append(&self, piece: &str, input_ids: &mut Vec<i64>) -> Result<()> {
        let encoded = self
            .tokenizer
            .encode(piece, false)
            .map_err(|error| anyhow!("GLiNER tokenization failed: {error}"))?;
        input_ids.extend(encoded.get_ids().iter().copied().map(i64::from));
        Ok(())
    }
}
