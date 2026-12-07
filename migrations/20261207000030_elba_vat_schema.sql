ALTER TABLE elba_module_profiles DROP CONSTRAINT elba_module_profiles_vat_check;
ALTER TABLE elba_module_profiles ADD CONSTRAINT elba_module_profiles_vat_check
    CHECK (vat IN ('withoutNds', 'nds0', 'nds5', 'nds10', 'nds20', 'nds22')) NOT VALID;
