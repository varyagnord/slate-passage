-- Preserve legacy settings and immutable order routes. New choices are explicit.
ALTER TABLE mspos_control DROP CONSTRAINT mspos_control_mode_check,
 ADD CONSTRAINT mspos_control_mode_check CHECK(mode IN
 ('configured','pause','mspos','cloud_checks','cloud_kassir_own_kkt'));
