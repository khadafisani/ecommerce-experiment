ALTER TABLE search_keyword_terms
    ADD COLUMN embedding_zstd BLOB NULL,
    ADD COLUMN needs_embedding BOOLEAN AS (
        embedding_zstd IS NULL AND CHAR_LENGTH(phrase) BETWEEN 1 AND 72
        AND CHAR_LENGTH(phrase) - CHAR_LENGTH(REPLACE(phrase, ' ', '')) < 8
    ) VIRTUAL,
    ADD INDEX keyword_embedding_pending (needs_embedding, id);
