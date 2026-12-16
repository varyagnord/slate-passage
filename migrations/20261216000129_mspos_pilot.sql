ALTER TABLE mspos_jobs DROP CONSTRAINT mspos_jobs_amount_check,
 ADD CONSTRAINT mspos_jobs_amount_check CHECK (
 (kind='Income' AND amount IN (1000,2000)) OR
 (kind='IncomeReturn' AND amount BETWEEN 1 AND 2000));
