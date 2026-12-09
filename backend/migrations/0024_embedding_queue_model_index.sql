ALTER TABLE product_embeddings
    ADD INDEX embedding_model_due (model, next_attempt_at, product_id);
