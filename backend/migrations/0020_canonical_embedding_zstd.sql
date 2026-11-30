-- Keep the nullable JSON column readable until existing rows are converted.
ALTER TABLE search_canonical_products
    ADD COLUMN embedding_zstd BLOB NULL,
    ALGORITHM=INSTANT;
