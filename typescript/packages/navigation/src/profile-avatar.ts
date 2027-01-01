import { useState } from 'react';
import { getNavigationProfileLabel, type NavigationProfile } from './index.js';

export interface ProfileAvatar {
  /** Missing when the avatar shows the initials or a glyph of the product. */
  readonly imageUrl: string | undefined;
  readonly onImageError: () => void;
  /** Starts with the initials while they are on the screen. */
  readonly name: string;
}

export function useProfileAvatar(profile: NavigationProfile<string>): ProfileAvatar {
  const [failedUrl, setFailedUrl] = useState<string>();
  const custom = profile.renderAvatar !== undefined;
  const imageUrl = custom || failedUrl === profile.imageUrl ? undefined : profile.imageUrl;
  const label = getNavigationProfileLabel(profile);
  const showsInitials = !custom && imageUrl === undefined && profile.initials.trim() !== '';
  return {
    imageUrl,
    onImageError: () => {
      setFailedUrl(profile.imageUrl);
    },
    name: showsInitials ? `${profile.initials}, ${label}` : label,
  };
}
