CREATE OR REPLACE VIEW recommendation_product_text AS
SELECT p.id,
    CONCAT('passage: ',p.name,' | ',COALESCE(b.name,''),' | ',p.description) AS passage
FROM products p JOIN shops s ON s.id=p.shop_id
LEFT JOIN taxonomy b ON b.id=p.brand_id
WHERE p.status='active' AND NOT s.suspended;

CREATE OR REPLACE VIEW search_canonical_embedding_text AS
SELECT c.id, CONCAT('passage: ',k.phrase,' | ',c.brand,' | ',
    COALESCE((SELECT LEFT(p.description,400)
        FROM search_catalog_sources s JOIN products p ON p.id=s.product_id
        WHERE s.canonical_id=c.id AND s.variant_id=0 ORDER BY s.product_id LIMIT 1),'')) AS passage
FROM search_canonical_products c JOIN search_keyword_terms k ON k.id=c.keyword_id
WHERE EXISTS (SELECT 1 FROM search_catalog_sources s WHERE s.canonical_id=c.id AND s.variant_id=0);

UPDATE product_embeddings e JOIN recommendation_product_text t ON t.id=e.product_id
SET e.embedding=NULL,e.embedding_zstd=NULL,e.fingerprint=SHA2(t.passage,256),
    e.next_attempt_at=UTC_TIMESTAMP(6)
WHERE e.fingerprint<>SHA2(t.passage,256);

UPDATE search_canonical_products
SET dirty=TRUE,embedded=FALSE,embedding=NULL,embedding_zstd=NULL,
    embedding_fingerprint=NULL,embedding_model=NULL;

CREATE OR REPLACE TRIGGER search_shop_update
AFTER UPDATE ON shops FOR EACH ROW
BEGIN
    IF NEW.id <> OLD.id THEN
        INSERT INTO search_sync_jobs(entity_type,entity_id) VALUES ('shop',OLD.id)
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6);
    END IF;
    IF NEW.id <> OLD.id OR NOT (BINARY NEW.name <=> BINARY OLD.name) OR NEW.suspended <> OLD.suspended THEN
        INSERT INTO search_sync_jobs(entity_type,entity_id) VALUES ('shop',NEW.id)
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6);
    END IF;
    IF NEW.id <> OLD.id OR NEW.suspended <> OLD.suspended THEN
        INSERT INTO search_sync_jobs(entity_type,entity_id)
        SELECT 'product',p.id FROM products p WHERE p.shop_id IN (OLD.id,NEW.id)
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6);
    END IF;
END;

CREATE OR REPLACE TRIGGER search_taxonomy_update
AFTER UPDATE ON taxonomy FOR EACH ROW
BEGIN
    IF (NEW.kind='brand' OR OLD.kind='brand')
       AND (NEW.id <> OLD.id OR NOT (BINARY NEW.name <=> BINARY OLD.name)) THEN
        INSERT INTO search_sync_jobs(entity_type,entity_id)
        SELECT 'product',p.id FROM products p WHERE p.brand_id IN (OLD.id,NEW.id)
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6);
    END IF;
END;

INSERT INTO search_sync_jobs(entity_type,entity_id)
SELECT 'product',id FROM products WHERE TRUE
ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6);
