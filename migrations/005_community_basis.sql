-- Base 3D orthonormée du disque de chaque galaxie : (eu, ev) plan du disque,
-- en = normale. Le layout place les repositories LE LONG de ces axes (bras
-- log : theta = arm·TAU/arms − 2.6·ln(r/0.07·R)) ; les impostors de vue
-- lointaine RECONSTRUISENT le disque dans cette même base pour être
-- parfaitement alignés sur les vraies étoiles.
-- Pics de spirale (wind=2.6, pitch=0.07) : constantes partagées avec le
-- layout et le shader galaxy.wgsl.
ALTER TABLE communities ADD COLUMN IF NOT EXISTS basis_u DOUBLE PRECISION[3] NOT NULL DEFAULT ARRAY[1.0, 0.0, 0.0];
ALTER TABLE communities ADD COLUMN IF NOT EXISTS basis_v DOUBLE PRECISION[3] NOT NULL DEFAULT ARRAY[0.0, 0.0, 1.0];
ALTER TABLE communities ADD COLUMN IF NOT EXISTS basis_n DOUBLE PRECISION[3] NOT NULL DEFAULT ARRAY[0.0, 1.0, 0.0];
