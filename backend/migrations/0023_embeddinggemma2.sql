-- Existing canonical and keyword vectors predate model tags. A NULL tag queues
-- eligible rows for inference and keeps their E5 blobs out of Gemma reads.
ALTER TABLE product_embeddings
    ADD INDEX product_embedding_model (model, product_id);

ALTER TABLE search_canonical_products
    ADD COLUMN embedding_model VARCHAR(60) NULL,
    ADD COLUMN needs_embedding BOOLEAN AS (
        NOT embedded OR embedding_model IS NULL
    ) VIRTUAL,
    ADD INDEX canonical_embedding_pending (needs_embedding, id);

ALTER TABLE search_keyword_terms
    DROP INDEX keyword_embedding_pending,
    DROP COLUMN needs_embedding,
    ADD COLUMN embedding_model VARCHAR(60) NULL;

ALTER TABLE search_keyword_terms
    ADD COLUMN needs_embedding BOOLEAN AS (
        (embedding_zstd IS NULL OR embedding_model IS NULL)
        AND CHAR_LENGTH(phrase) BETWEEN 1 AND 72
        AND CHAR_LENGTH(phrase) - CHAR_LENGTH(REPLACE(phrase, ' ', '')) < 8
    ) VIRTUAL,
    ADD INDEX keyword_embedding_pending (needs_embedding, id);
