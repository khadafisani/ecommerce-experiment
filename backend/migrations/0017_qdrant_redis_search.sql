-- Track the text represented by each canonical embedding so changed descriptions are re-embedded.
ALTER TABLE search_canonical_products ADD COLUMN embedding_fingerprint CHAR(64) NULL;

CREATE VIEW search_canonical_embedding_text AS
SELECT c.id, CONCAT('passage: ',k.phrase,' | ',c.brand,' | ',c.category,' | ',
    COALESCE((SELECT LEFT(p.description,400)
        FROM search_catalog_sources s JOIN products p ON p.id=s.product_id
        WHERE s.canonical_id=c.id AND s.variant_id=0 ORDER BY s.product_id LIMIT 1),'')) AS passage
FROM search_canonical_products c JOIN search_keyword_terms k ON k.id=c.keyword_id
WHERE EXISTS (SELECT 1 FROM search_catalog_sources s WHERE s.canonical_id=c.id AND s.variant_id=0);

UPDATE search_canonical_products c JOIN search_canonical_embedding_text t ON t.id=c.id
SET c.embedding_fingerprint=SHA2(t.passage,256)
WHERE c.embedded AND c.embedding IS NOT NULL;

CREATE TRIGGER search_variant_stock_change
AFTER UPDATE ON variants FOR EACH ROW
BEGIN
    IF NEW.enabled AND OLD.enabled AND (OLD.stock > 0) <> (NEW.stock > 0) THEN
        INSERT INTO search_sync_jobs(entity_type,entity_id) VALUES ('product',NEW.product_id)
        ON DUPLICATE KEY UPDATE revision=revision+1,updated_at=CURRENT_TIMESTAMP(6);
    END IF;
END;
