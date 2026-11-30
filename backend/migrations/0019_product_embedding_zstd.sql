-- Keep the nullable JSON column readable until existing rows are converted.
ALTER TABLE product_embeddings
    ADD COLUMN embedding_zstd BLOB NULL,
    ALGORITHM=INSTANT;
