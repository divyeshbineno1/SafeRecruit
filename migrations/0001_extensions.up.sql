-- Extensions. pgvector's `vector` (columns land in P5) and `btree_gist` (required to combine
-- `=` and `&&` operators in the one-current-golden EXCLUDE index).
CREATE EXTENSION IF NOT EXISTS vector;
CREATE EXTENSION IF NOT EXISTS btree_gist;
