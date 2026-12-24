(function () {
  const PRESETS = {
    yandex: {
      title: 'Yandex Object Storage',
      slug: 'yandex-main',
      endpoint: 'https://storage.yandexcloud.net',
      region: 'ru-central1',
      pathStyle: true,
    },
    selectel: {
      title: 'Selectel S3',
      slug: 'selectel-main',
      endpoint: 'https://s3.ru-7.storage.selcloud.ru',
      region: 'ru-7',
      pathStyle: true,
    },
    vk_cloud: {
      title: 'VK Cloud S3',
      slug: 'vkcloud-main',
      endpoint: 'https://hb.ru-msk.vkcloud-storage.ru',
      region: 'ru-msk',
      pathStyle: true,
    },
    cloud_ru: {
      title: 'Cloud.ru Evolution S3',
      slug: 'cloudru-main',
      endpoint: 'https://s3.cloud.ru',
      region: 'ru-central-1',
      pathStyle: true,
    },
    timeweb: {
      title: 'Timeweb Cloud S3',
      slug: 'timeweb-s3',
      endpoint: 'https://s3.twcstorage.ru',
      region: 'ru-1',
      pathStyle: true,
    },
    beget: {
      title: 'Beget S3',
      slug: 'beget-s3',
      endpoint: 'https://s3.ru1.storage.beget.cloud',
      region: 'ru-1',
      pathStyle: true,
    },
    firstvds: {
      title: 'FirstVDS S3',
      slug: 'firstvds-s3',
      endpoint: 'https://s3.firstvds.ru',
      region: 'ru-1',
      pathStyle: true,
    },
    minio: {
      title: 'MinIO (Свой сервер)',
      slug: 'minio-local',
      endpoint: 'https://s3.example.com',
      region: 'us-east-1',
      pathStyle: true,
    },
    aws: {
      title: 'Amazon S3',
      slug: 'aws-s3',
      endpoint: 'https://s3.eu-central-1.amazonaws.com',
      region: 'eu-central-1',
      pathStyle: false,
    },
    cloudflare_r2: {
      title: 'Cloudflare R2',
      slug: 'cloudflare-r2',
      endpoint: 'https://ACCOUNT_ID.r2.cloudflarestorage.com',
      region: 'auto',
      pathStyle: true,
    },
    custom: {
      title: 'Другое S3-хранилище',
      slug: 'custom-s3',
      endpoint: 'https://',
      region: 'ru-1',
      pathStyle: true,
    },
  };

  function initStoragePage() {
    const form = document.getElementById('s3-target-form');
    if (!form || form.dataset.bound === '1') return;
    form.dataset.bound = '1';

    const fId = form.querySelector('[name="target_id"]');
    const fTitle = form.querySelector('[name="title"]');
    const fSlug = form.querySelector('[name="slug"]');
    const fProvider = form.querySelector('[name="provider"]');
    const fEndpoint = form.querySelector('[name="endpoint_url"]');
    const fRegion = form.querySelector('[name="region"]');
    const fBucket = form.querySelector('[name="bucket"]');
    const fPrefix = form.querySelector('[name="key_prefix"]');
    const fPathStyle = form.querySelector('[name="path_style"]');
    const fAccess = form.querySelector('[name="access_key_id"]');
    const fSecret = form.querySelector('[name="secret_access_key"]');
    const fPublic = form.querySelector('[name="public_base_url"]');
    const fPriority = form.querySelector('[name="priority"]');
    const fEnabled = form.querySelector('[name="enabled"]');
    const fWrite = form.querySelector('[name="role_write"]');
    const fBackup = form.querySelector('[name="role_backup"]');
    const fRel = form.querySelector('[name="use_for_releases"]');
    const fMedia = form.querySelector('[name="use_for_media"]');
    const heading = document.getElementById('s3-form-heading');
    const secretHint = document.getElementById('s3-secret-hint');
    const resetBtn = document.getElementById('s3-form-reset');

    document.querySelectorAll('[data-s3-preset]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const key = btn.getAttribute('data-s3-preset');
        const p = PRESETS[key];
        if (!p) return;
        fProvider.value = key;
        if (!fId.value) {
          if (!fTitle.value.trim()) fTitle.value = p.title;
          if (!fSlug.value.trim()) fSlug.value = p.slug;
        }
        fEndpoint.value = p.endpoint;
        fRegion.value = p.region;
        fPathStyle.checked = !!p.pathStyle;
        document.querySelectorAll('[data-s3-preset]').forEach((b) => {
          b.setAttribute('aria-pressed', b === btn ? 'true' : 'false');
        });
      });
    });

    document.querySelectorAll('[data-edit-target]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const d = btn.dataset;
        fId.value = d.targetId || '';
        fTitle.value = d.title || '';
        fSlug.value = d.slug || '';
        fProvider.value = d.provider || 'custom';
        fEndpoint.value = d.endpoint || '';
        fRegion.value = d.region || '';
        fBucket.value = d.bucket || '';
        fPrefix.value = d.prefix || '';
        fPathStyle.checked = d.pathStyle === '1';
        fAccess.value = d.accessKey || '';
        fSecret.value = '';
        fSecret.required = false;
        fPublic.value = d.publicUrl || '';
        fPriority.value = d.priority || '100';
        fEnabled.checked = d.enabled === '1';
        fWrite.checked = d.roleWrite === '1';
        fBackup.checked = d.roleBackup === '1';
        fRel.checked = d.useReleases === '1';
        fMedia.checked = d.useMedia === '1';
        if (heading) heading.textContent = 'Редактировать хранилище: ' + (d.title || '');
        if (secretHint) secretHint.textContent = 'Оставьте пустым, чтобы сохранить текущий зашифрованный Secret Key.';
        if (resetBtn) resetBtn.hidden = false;
        form.scrollIntoView({ behavior: 'smooth', block: 'start' });
        fTitle.focus();
      });
    });

    if (resetBtn) {
      resetBtn.addEventListener('click', () => {
        form.reset();
        fId.value = '';
        fSecret.required = true;
        if (heading) heading.textContent = 'Подключить новое S3-хранилище';
        if (secretHint) secretHint.textContent = 'Ключ шифруется AES-256-GCM при сохранении и никогда не отображается повторно.';
        resetBtn.hidden = true;
      });
    }

    const writeSelect = document.getElementById('policy-write-mode');
    const evictWrap = document.getElementById('policy-evict-wrap');
    if (writeSelect && evictWrap) {
      const syncEvictHint = () => {
        evictWrap.classList.toggle('opacity-60', writeSelect.value !== 'primary_s3_only');
      };
      writeSelect.addEventListener('change', syncEvictHint);
      syncEvictHint();
    }
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initStoragePage);
  } else {
    initStoragePage();
  }
  document.addEventListener('htmx:after:swap', initStoragePage);
})();
